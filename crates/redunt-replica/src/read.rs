//! Read consistency modes (replication.md §4).
//!
//! Three modes, strongest to weakest. The design's "never claim freshness you do
//! not have" rule (ADR-006) is encoded here: a follower read carries its
//! [lag](FollowerRead::lag) so a caller cannot silently present stale data as
//! fresh.

use redunt_partition::{NodeId, VpId};

/// A read mode, strongest to weakest (replication.md §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMode {
    /// Served by the Raft leader under a read-index/lease guard: observes every
    /// prior commit (linearizable).
    LinearizableLeader,
    /// Served by the leader within a time-bounded lease: linearizable in-lease
    /// with no per-read consensus round.
    LeaderLease,
    /// Served by any replica at its applied index: **bounded-stale**, with the
    /// staleness reported.
    FollowerRead,
}

impl ReadMode {
    /// Whether a read in this mode observes all prior commits (strongly
    /// consistent).
    pub fn is_strongly_consistent(self) -> bool {
        matches!(self, ReadMode::LinearizableLeader | ReadMode::LeaderLease)
    }

    /// Whether the mode reports staleness that callers must surface.
    pub fn reports_staleness(self) -> bool {
        matches!(self, ReadMode::FollowerRead)
    }
}

/// The result of a follower read: the committed index the replica can serve and
/// how far it trails the group's committed index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowerRead {
    /// The partition the read targets.
    pub vp: VpId,
    /// The replica that served the read.
    pub node: NodeId,
    /// The snapshot index the replica serves (its applied index).
    pub commit_index: u64,
    /// The replication lag: group committed index minus this replica's applied
    /// index. Reported, never hidden.
    pub lag: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leader_modes_are_strong_but_followers_report_staleness() {
        assert!(ReadMode::LinearizableLeader.is_strongly_consistent());
        assert!(ReadMode::LeaderLease.is_strongly_consistent());
        assert!(!ReadMode::FollowerRead.is_strongly_consistent());

        assert!(!ReadMode::LinearizableLeader.reports_staleness());
        assert!(!ReadMode::LeaderLease.reports_staleness());
        assert!(ReadMode::FollowerRead.reports_staleness());
    }
}
