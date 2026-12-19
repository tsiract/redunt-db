//! Read-consistency validation for the **real** per-partition Raft path (P1.6c).
//!
//! The three advertised read modes ([`ReadMode`]) carry a promise, and this file
//! checks the promise against a live [`RaftGroup`] driven by the established
//! `etcd-io/raft` state machine — not the M8 simulator:
//!
//! * **linearizable leader / lease reads** observe every prior commit (a read
//!   served by the leader sees everything a quorum-acked write made durable);
//! * **bounded-stale follower reads** never overstate freshness: the index a
//!   follower reports is exactly its own applied index, its reported lag is the
//!   true distance to the group's committed index, and a caller bounding
//!   staleness can trust that lag.
//!
//! The load-bearing invariant (ADR-006, "never claim freshness you do not have")
//! is that a follower read's reported `commit_index` is **always ≤** the group's
//! committed index — a follower can never present stale data as fresh.

use proptest::prelude::*;
use redunt_partition::{NodeId, VpId};
use redunt_replica::{Consistency, FailureDomain, FollowerRead, RaftGroup, ReadMode};

fn group(rf: usize, vp: u32) -> RaftGroup {
    let members: Vec<(NodeId, FailureDomain)> = (0..rf as u64)
        .map(|i| (NodeId::new(i + 1), FailureDomain::new(i as u32)))
        .collect();
    RaftGroup::bootstrap(VpId(vp), &members).unwrap()
}

/// The index a strongly-consistent (linearizable/lease) read observes: the
/// current leader's applied index. A leader serves a read only once it has
/// applied every entry it committed, so this observes all prior commits.
fn strong_read_index(g: &RaftGroup) -> u64 {
    let leader = g.leader().expect("a live leader exists");
    g.applied_index(leader).expect("leader applied index")
}

/// Whether a caller that accepts at most `max_lag` staleness would accept the
/// read — the encoded `Consistency::BoundedStale` rule.
fn within_bound(consistency: Consistency, read: &FollowerRead) -> bool {
    match consistency {
        Consistency::BoundedStale { max_lag } => read.lag <= max_lag,
        Consistency::Linearizable | Consistency::SnapshotAtCommitTs => false,
    }
}

/// A linearizable leader read observes every prior commit: after each
/// quorum-acked write, the leader (which is now at the group's committed index)
/// can serve the just-committed command.
#[test]
fn a_linearizable_leader_read_observes_every_prior_commit() {
    let mut g = group(3, 1);
    assert!(ReadMode::LinearizableLeader.is_strongly_consistent());
    assert!(!ReadMode::LinearizableLeader.reports_staleness());

    let mut committed = Vec::new();
    for i in 0..8u8 {
        let command = vec![i];
        let c = g.propose(command.clone()).unwrap();
        assert!(c.is_committed(), "a quorum write must commit");
        committed.push((c.index(), command));

        // A linearizable read right after the ack observes this commit — and,
        // because applied == committed, every earlier one too.
        assert_eq!(strong_read_index(&g), g.commit_index());
        for (index, bytes) in &committed {
            assert_eq!(g.command_at(*index).unwrap(), bytes.as_slice());
        }
    }
}

/// A lease read is linearizable in steady state: it observes the same committed
/// state as a linearizable read, without moving the group (no new election).
#[test]
fn a_lease_read_is_linearizable_in_steady_state() {
    let mut g = group(3, 1);
    assert!(ReadMode::LeaderLease.is_strongly_consistent());
    assert!(!ReadMode::LeaderLease.reports_staleness());

    for i in 0..4u8 {
        assert!(g.propose([i]).unwrap().is_committed());
    }
    let term_before = g.term();
    let leader = g.leader().unwrap();

    // Both strong modes observe the full committed prefix and leave the term
    // (and leader) untouched.
    assert_eq!(strong_read_index(&g), g.commit_index());
    assert_eq!(g.term(), term_before);
    assert_eq!(g.leader(), Some(leader));
}

/// A linearizable read never observes an uncommitted write: with no quorum a
/// write stays `Pending`, the committed index does not move, and the leader's
/// applied index cannot include it.
#[test]
fn a_strong_read_never_observes_an_uncommitted_write() {
    let mut g = group(3, 1);
    assert!(g.propose(b"durable").unwrap().is_committed());
    let committed_before = g.commit_index();

    // Drop below quorum, then propose: it must stay pending (not durable).
    g.fail(NodeId::new(2)).unwrap();
    g.fail(NodeId::new(3)).unwrap();
    let c = g.propose(b"lost").unwrap();
    assert!(!c.is_committed(), "below quorum must not commit");
    assert!(c.index() > committed_before, "the pending entry is ahead");

    // A strong read observes only the committed prefix; the pending entry is
    // beyond what the leader has applied.
    assert_eq!(strong_read_index(&g), committed_before);
    assert_eq!(g.commit_index(), committed_before);
    assert!(g.command_at(c.index()).is_none());
}

/// A follower read never overstates freshness: its reported index is exactly the
/// replica's own applied index, its lag is the true distance to the group's
/// committed index, and it is never ahead of the group.
#[test]
fn a_follower_read_never_overstates_freshness() {
    let mut g = group(3, 1);
    assert!(ReadMode::FollowerRead.reports_staleness());
    assert!(!ReadMode::FollowerRead.is_strongly_consistent());

    // A follower falls behind, then returns — it must report the gap.
    let laggard = NodeId::new(3);
    g.fail(laggard).unwrap();
    for i in 0..5u8 {
        assert!(g.propose([i]).unwrap().is_committed());
    }
    g.revive(laggard).unwrap();

    let group_commit = g.commit_index();
    for node in g.members() {
        let read = g.follower_read(node).unwrap();
        assert_eq!(read.node, node);
        assert_eq!(read.commit_index, g.applied_index(node).unwrap());
        // Never fresher than the group…
        assert!(
            read.commit_index <= group_commit,
            "follower cannot be ahead"
        );
        // …and the reported lag is the honest distance.
        assert_eq!(read.lag, group_commit - read.commit_index);
    }

    // The laggard is genuinely behind, so it reports a non-zero lag and its
    // reported index is strictly below the group's committed index.
    let read = g.follower_read(laggard).unwrap();
    assert!(read.lag > 0);
    assert!(read.commit_index < group_commit);
}

/// A bounded-stale read is accepted only within its bound: a caller bounding lag
/// at `max_lag` rejects a still-lagging follower and accepts a caught-up one.
#[test]
fn a_bounded_stale_read_is_accepted_only_within_its_bound() {
    let mut g = group(3, 1);
    let laggard = NodeId::new(3);
    g.fail(laggard).unwrap();
    for i in 0..4u8 {
        assert!(g.propose([i]).unwrap().is_committed());
    }
    g.revive(laggard).unwrap();

    let read = g.follower_read(laggard).unwrap();
    assert!(read.lag > 0);

    // Strict freshness (max_lag = 0) cannot be satisfied by a lagging replica…
    assert!(!within_bound(
        Consistency::BoundedStale { max_lag: 0 },
        &read
    ));
    // …but a bound at least as large as the true lag is honest to accept.
    assert!(within_bound(
        Consistency::BoundedStale { max_lag: read.lag },
        &read
    ));
    // A leader/lease read is not a bounded-stale read at all.
    assert!(!within_bound(Consistency::Linearizable, &read));

    // Let the laggard catch up: now a strict bound is satisfiable.
    assert!(g.propose(b"catch-up").unwrap().is_committed());
    let caught = g.follower_read(laggard).unwrap();
    assert_eq!(caught.lag, 0);
    assert!(within_bound(
        Consistency::BoundedStale { max_lag: 0 },
        &caught
    ));
}

/// A leader failover loses no committed data: the successor's leader reads and
/// every surviving follower's reads still observe the whole committed prefix.
#[test]
fn a_strong_read_after_failover_still_observes_every_commit() {
    let mut g = group(3, 1);
    for i in 0..6u8 {
        assert!(g.propose([i]).unwrap().is_committed());
    }
    let committed = g.commit_index();

    // The old leader fails; a successor is elected.
    let old = g.leader().unwrap();
    g.fail(old).unwrap();
    g.campaign(g.members().into_iter().find(|&n| n != old).unwrap())
        .unwrap();

    // The successor's strong read observes every committed entry.
    assert_ne!(g.leader(), Some(old));
    assert!(strong_read_index(&g) >= committed);
    assert_eq!(g.command_at(committed).unwrap(), &[5u8]);

    // Every live follower's read is still never ahead of the group.
    for node in g.members() {
        let read = g.follower_read(node).unwrap();
        assert!(read.commit_index <= g.commit_index());
    }
}

proptest! {
    /// Across any live replica of any RF-3..RF-5 group, the follower-read
    /// invariant holds: the reported index never exceeds the group's committed
    /// index, and the reported lag is exactly the gap (never negative, never
    /// understated).
    #[test]
    fn follower_reads_never_overstate_across_shapes(
        rf in 3usize..6,
        writes in 0usize..24,
        victim in 0usize..6,
    ) {
        let mut g = group(rf, 11);
        let laggard = NodeId::new(((victim % rf) as u64) + 1);
        g.fail(laggard).unwrap();
        // The victim may have been the leader; elect a successor so writes flow.
        if g.leader().is_none() {
            let successor = g.members().into_iter().find(|&n| n != laggard).unwrap();
            g.campaign(successor).unwrap();
        }
        for i in 0..writes {
            let c = g.propose(format!("w{i}")).unwrap();
            prop_assert!(c.is_committed());
        }
        g.revive(laggard).unwrap();

        let group_commit = g.commit_index();
        for node in g.members() {
            let read = g.follower_read(node).unwrap();
            prop_assert!(read.commit_index <= group_commit);
            prop_assert_eq!(read.lag, group_commit - read.commit_index);
            prop_assert_eq!(read.commit_index, g.applied_index(node).unwrap());
        }
    }
}
