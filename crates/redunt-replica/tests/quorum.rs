//! Property and acceptance tests for the replication feasibility harness (WS8).
//!
//! These assert the load-bearing replication invariants the design depends on:
//! a quorum write is durable and survives one replica loss; the committed prefix
//! is never lost across a leader failover; a write below quorum is *never*
//! reported durable; catch-up picks a snapshot only when the needed entries were
//! compacted away; and groups are independent (no global consensus group).

use proptest::prelude::*;
use redunt_partition::{NodeId, VpId};
use redunt_replica::{
    CatchUp, ConsistencyContract, FailureDomain, ReplicaGroup, DEFAULT_REPLICATION_FACTOR,
};

fn group(rf: usize, vp: u64) -> ReplicaGroup {
    let members: Vec<(NodeId, FailureDomain)> = (0..rf as u64)
        .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
        .collect();
    ReplicaGroup::new(VpId(vp as u32), &members, NodeId::new(0)).unwrap()
}

proptest! {
    /// A quorum (majority) write is durable, and one replica loss never drops a
    /// committed entry from the surviving quorum (WS8 acceptance 1).
    #[test]
    fn quorum_writes_survive_one_replica_loss(
        rf in 3usize..6,
        writes in 1usize..32,
        victim in 0usize..8,
    ) {
        let mut g = group(rf, 1);
        for i in 0..writes {
            let command = format!("w{i}");
            let c = g.propose(command).unwrap();
            prop_assert!(c.is_committed());
        }
        g.apply_all();
        prop_assert_eq!(g.commit_index(), writes as u64);

        // Lose any one replica; a quorum still holds every committed entry.
        let victim = NodeId::new((victim % rf) as u64);
        g.fail(victim).unwrap();
        let holders = g
            .nodes()
            .into_iter()
            .filter(|&n| n != victim && g.command_at(n, writes as u64).is_ok())
            .count();
        prop_assert!(holders >= g.quorum());
        prop_assert_eq!(g.commit_index(), writes as u64);
    }

    /// A write that cannot reach a quorum is reported pending — never durable —
    /// and the committed index does not move (WS8 acceptance 1, negative case).
    #[test]
    fn a_write_below_quorum_never_commits(rf in 3usize..6) {
        let mut g = group(rf, 7);
        prop_assert!(g.propose(b"first").unwrap().is_committed());
        let committed = g.commit_index();

        // Kill enough *followers* to drop below quorum (leader stays alive).
        let to_kill = rf - g.quorum() + 1;
        for i in 1..=to_kill {
            g.fail(NodeId::new(i as u64)).unwrap();
        }
        let c = g.propose(b"lost").unwrap();
        prop_assert!(!c.is_committed());
        prop_assert_eq!(g.commit_index(), committed);
    }

    /// The committed prefix is never lost when the leader fails and a successor
    /// is elected (WS8 acceptance 2).
    #[test]
    fn leader_failover_preserves_the_committed_prefix(rf in 3usize..6, writes in 1usize..24) {
        let mut g = group(rf, 3);
        for i in 0..writes {
            let command = format!("w{i}");
            prop_assert!(g.propose(command).unwrap().is_committed());
        }
        g.apply_all();
        let committed = g.commit_index();

        g.fail(g.leader()).unwrap();
        let new_leader = g.elect_successor();
        prop_assert!(new_leader.is_some());
        let new_leader = new_leader.unwrap();

        // The committed index is unchanged and the new leader holds it all.
        prop_assert_eq!(g.commit_index(), committed);
        prop_assert!(g.command_at(new_leader, committed).is_ok());
    }

    /// A far-behind replica whose entries were compacted away must be caught up
    /// by a snapshot, not by incremental replay (WS8 acceptance 3).
    #[test]
    fn compacted_replica_catches_up_by_snapshot(writes in 1usize..24) {
        let mut g = group(3, 5);
        let follower = NodeId::new(2);
        g.fail(follower).unwrap();
        for i in 0..writes {
            let command = format!("w{i}");
            prop_assert!(g.propose(command).unwrap().is_committed());
        }
        g.apply_all();
        g.compact(g.commit_index()).unwrap();
        g.revive(follower).unwrap();

        match g.catch_up(follower).unwrap() {
            CatchUp::Snapshot { at_index } => prop_assert_eq!(at_index, g.commit_index()),
            other => prop_assert!(false, "expected snapshot catch-up, got {:?}", other),
        }
    }

    /// Two partitions never share consensus state — there is no global consensus
    /// group (WS8 acceptance 4).
    #[test]
    fn partitions_never_share_consensus_state(vp_a in any::<u32>(), vp_b in any::<u32>()) {
        prop_assume!(vp_a != vp_b);
        let mut a = group(3, u64::from(vp_a));
        let b = group(3, u64::from(vp_b));
        a.propose(b"x").unwrap();
        a.fail(a.leader()).unwrap();
        a.elect_successor();

        // Group b is untouched by anything that happened in group a.
        prop_assert_eq!(b.term(), 1);
        prop_assert_eq!(b.commit_index(), 0);
        prop_assert_eq!(b.leader(), NodeId::new(0));
        prop_assert_eq!(a.vp(), VpId(vp_a));
        prop_assert_eq!(b.vp(), VpId(vp_b));
    }
}

/// The Phase 1 contract states its own limits (WS8 acceptance 5): RF=3, quorum 2,
/// one tolerated failure, and the explicit non-goals.
#[test]
fn phase1_contract_is_documented_and_bounded() {
    let c = ConsistencyContract::phase1_default();
    assert_eq!(c.replication_factor, DEFAULT_REPLICATION_FACTOR);
    assert_eq!(c.quorum, 2);
    assert_eq!(c.tolerates_replica_failures, 1);
    assert!(c.durable_on_quorum);
    assert!(!c.cross_partition_atomic);
    assert!(!c.global_consensus_group);
    assert!(!c.last_write_wins);

    let text = c.describe();
    assert!(text.contains("RF=3"));
    assert!(text.contains("tolerates 1 simultaneous replica failure"));
    assert!(text.contains("cross-partition atomicity: no"));
}

/// Placement spread: a single failure domain cannot take a quorum when the
/// replicas occupy distinct domains (replication.md §9).
#[test]
fn replicas_spread_across_failure_domains() {
    let g = group(3, 1);
    assert!(g.spans_distinct_domains());

    // Two replicas sharing a domain would let one domain failure break quorum.
    let members = [
        (NodeId::new(0), FailureDomain::new(0)),
        (NodeId::new(1), FailureDomain::new(0)),
        (NodeId::new(2), FailureDomain::new(1)),
    ];
    let g = ReplicaGroup::new(VpId(9), &members, NodeId::new(0)).unwrap();
    assert!(!g.spans_distinct_domains());
}
