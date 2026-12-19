//! Enforce the encoded consistency/durability contract as tests (P1.6g).
//!
//! [`contract`](redunt_replica::contract) *states* what Phase 1 guarantees — and,
//! just as importantly, what it does not. This file *enforces* every claim against
//! the **real** per-partition Raft group ([`RaftGroup`], the `etcd-io/raft` path),
//! so the contract cannot drift from behaviour: each field of
//! [`ConsistencyContract`] maps to at least one scenario here, and every failure
//! mode the contract implies — a tolerated replica loss, a loss of quorum, a
//! leader failure, a far-behind replica — has a test.

use proptest::prelude::*;
use redunt_partition::{NodeId, VpId};
use redunt_replica::{
    quorum, tolerated_replica_failures, Commit, ConsistencyContract, Error, FailureDomain,
    RaftGroup, DEFAULT_REPLICATION_FACTOR,
};

/// `rf` members with distinct failure domains, ids `1..=rf`.
fn members(rf: usize) -> Vec<(NodeId, FailureDomain)> {
    (1..=rf as u64)
        .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
        .collect()
}

/// A fresh group for `vp` with `rf` replicas (its leader is the lowest id).
fn group(rf: usize, vp: u32) -> RaftGroup {
    RaftGroup::bootstrap(VpId(vp), &members(rf)).expect("bootstrap a fresh group")
}

/// The non-leader replicas of `g`, ascending.
fn followers(g: &RaftGroup) -> Vec<NodeId> {
    let leader = g.leader();
    g.members()
        .into_iter()
        .filter(|n| Some(*n) != leader)
        .collect()
}

proptest! {
    /// `durable_on_quorum` + `tolerates_replica_failures`: a write commits while a
    /// quorum is alive; losing exactly the tolerated number of replicas still
    /// commits; one more loss (below quorum) yields `Pending` — never durable —
    /// and the committed index does not move. This pins `quorum(rf)` and
    /// `tolerated_replica_failures(rf)` to real behaviour for every RF 3..=6.
    #[test]
    fn quorum_and_tolerance_match_the_contract(rf in 3usize..=6) {
        let contract = ConsistencyContract::for_rf(rf);
        prop_assert_eq!(contract.quorum, quorum(rf));
        prop_assert_eq!(contract.tolerates_replica_failures, tolerated_replica_failures(rf));
        prop_assert!(contract.durable_on_quorum);

        let mut g = group(rf, 11);
        // A write with the whole group alive commits.
        prop_assert!(g.propose(b"first").unwrap().is_committed());

        // Lose exactly the tolerated number of replicas (never the leader): a
        // quorum still stands, so a write still commits.
        let losers = followers(&g);
        for &node in losers.iter().take(contract.tolerates_replica_failures) {
            g.fail(node).unwrap();
        }
        prop_assert!(g.propose(b"survives").unwrap().is_committed());

        // One more loss drops below quorum: the write is Pending, never durable,
        // and the committed index is unchanged.
        let committed = g.commit_index();
        g.fail(losers[contract.tolerates_replica_failures]).unwrap();
        let c = g.propose(b"below-quorum").unwrap();
        prop_assert!(!c.is_committed());
        assert!(matches!(c, Commit::Pending { .. }));
        prop_assert_eq!(g.commit_index(), committed);
    }

    /// A committed prefix survives a replica loss, and the lost replica converges
    /// when it returns — no committed entry is stranded on a failed replica.
    #[test]
    fn a_replica_loss_keeps_the_committed_prefix_and_the_loser_catches_up(
        rf in 3usize..=6,
        writes in 1usize..20,
    ) {
        let mut g = group(rf, 5);
        for i in 0..writes {
            let command = format!("w{}", i);
            let c = g.propose(command).unwrap();
            prop_assert!(c.is_committed());
        }
        let committed = g.commit_index();
        prop_assert!(committed >= writes as u64);

        // Lose one follower: the group still commits new writes...
        let loser = followers(&g)[0];
        g.fail(loser).unwrap();
        prop_assert!(g.propose(b"after").unwrap().is_committed());
        prop_assert!(g.commit_index() >= committed);

        // ...and the loser, once back, is driven to the committed index, so nothing
        // committed was lost with it.
        g.revive(loser).unwrap();
        prop_assert!(g.propose(b"catch-up").unwrap().is_committed());
        prop_assert_eq!(g.applied_index(loser).unwrap(), g.commit_index());
    }

    /// `last_write_wins == false`: writes go through an elected leader only. When
    /// the leader fails, a write is *refused* — no arbitrary replica accepts it —
    /// until a real election promotes a successor, and the committed prefix
    /// survives the change.
    #[test]
    fn a_leader_failure_forces_an_election_not_last_write_wins(
        rf in 3usize..=6,
        writes in 1usize..16,
    ) {
        let mut g = group(rf, 3);
        for i in 0..writes {
            let command = format!("w{}", i);
            let c = g.propose(command).unwrap();
            prop_assert!(c.is_committed());
        }
        let committed = g.commit_index();

        let old_leader = g.leader().unwrap();
        let successor = followers(&g)[0]; // capture before failing the leader
        prop_assert_ne!(successor, old_leader);

        // Fail the leader: with no live leader a write is refused outright, never
        // silently accepted by a replica.
        g.fail(old_leader).unwrap();
        assert!(matches!(g.propose(b"x"), Err(Error::NoLeader { .. })));

        // A real election promotes a successor; the committed prefix is intact and
        // writes resume.
        g.campaign(successor).unwrap();
        let leader = g.leader().unwrap();
        prop_assert_ne!(leader, old_leader);
        prop_assert!(g.commit_index() >= committed);
        prop_assert!(g.propose(b"after").unwrap().is_committed());
    }

    /// Writes are leader-based: proposing on a non-leader is rejected, never
    /// applied silently.
    #[test]
    fn writes_are_rejected_on_a_non_leader(rf in 3usize..=6) {
        let mut g = group(rf, 9);
        let follower = followers(&g)[0];
        assert!(matches!(
            g.propose_on(follower, b"x"),
            Err(Error::NotLeader { .. })
        ));
    }

    /// `global_consensus_group == false`: each partition is an independent Raft
    /// group. A commit (and a failover) inside one partition leaves another
    /// partition's term, leader and commit index untouched — no shared state.
    #[test]
    fn partitions_have_independent_consensus(vp_a in any::<u32>(), vp_b in any::<u32>()) {
        prop_assume!(vp_a != vp_b);
        let mut a = group(3, vp_a);
        let b = group(3, vp_b);

        let b_term = b.term();
        let b_commit = b.commit_index();
        let b_leader = b.leader();

        // Commit and fail over inside partition a only.
        prop_assert!(a.propose(b"x").unwrap().is_committed());
        let old = a.leader().unwrap();
        a.fail(old).unwrap();
        a.campaign(NodeId::new(if old.get() == 2 { 3 } else { 2 })).unwrap();

        // Partition b is untouched by anything that happened in a.
        prop_assert_eq!(b.term(), b_term);
        prop_assert_eq!(b.commit_index(), b_commit);
        prop_assert_eq!(b.leader(), b_leader);
        prop_assert_eq!(a.vp(), VpId(vp_a));
        prop_assert_eq!(b.vp(), VpId(vp_b));
    }

    /// `cross_partition_atomic == false`: partitions commit independently. One
    /// partition can commit while another has lost quorum — there is no two-phase
    /// commit that would tie their outcomes together.
    #[test]
    fn partitions_commit_independently_without_two_phase_commit(rf in 3usize..=6) {
        let contract = ConsistencyContract::for_rf(rf);
        prop_assert!(!contract.cross_partition_atomic);

        let mut a = group(rf, 100);
        let mut b = group(rf, 200);

        // Drive b below quorum: fail every non-leader, leaving the leader alone.
        let b_leader = b.leader().unwrap();
        for node in b.members() {
            if node != b_leader {
                b.fail(node).unwrap();
            }
        }
        let b_write = b.propose(b"b-write").unwrap();
        prop_assert!(!b_write.is_committed());

        // Partition a, entirely unaffected, still commits its own write.
        prop_assert!(a.propose(b"a-write").unwrap().is_committed());
    }
}

/// The published Phase 1 contract states its limits, and the numbers it publishes
/// are exactly the ones `quorum`/`tolerated_replica_failures` compute.
#[test]
fn the_published_contract_matches_the_computed_quorum_rules() {
    let c = ConsistencyContract::phase1_default();
    assert_eq!(c.replication_factor, DEFAULT_REPLICATION_FACTOR);
    assert_eq!(c.quorum, quorum(c.replication_factor));
    assert_eq!(
        c.tolerates_replica_failures,
        tolerated_replica_failures(c.replication_factor)
    );
    assert!(c.durable_on_quorum);
    // The things Phase 1 explicitly does not do.
    assert!(!c.cross_partition_atomic);
    assert!(!c.global_consensus_group);
    assert!(!c.last_write_wins);

    let text = c.describe();
    assert!(text.contains("durable once committed"));
    assert!(text.contains("follower reads are bounded-stale"));
    assert!(text.contains("cross-partition atomicity: no"));
    assert!(text.contains("global consensus group: no"));
}
