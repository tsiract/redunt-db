//! The encoded consistency/durability contract (replication.md §11; ADR-005/006).
//!
//! These invariants are *asserted by tests*, not merely documented, so the system
//! cannot silently claim more than it provides (ADR-006: "never claim freshness
//! you do not have"). The contract states exactly which quorum, isolation, and
//! failure assumptions hold — and, just as importantly, what ReduntDB does **not**
//! do in Phase 1 (no global consensus group, no cross-partition atomicity, no
//! leaderless/LWW replication).

/// The Phase 1 default replication factor (replication.md §2).
pub const DEFAULT_REPLICATION_FACTOR: usize = 3;

/// The majority quorum size for replication factor `rf`.
pub fn quorum(rf: usize) -> usize {
    rf / 2 + 1
}

/// How many simultaneous replica failures an RF-`rf` group tolerates.
pub fn tolerated_replica_failures(rf: usize) -> usize {
    rf.saturating_sub(quorum(rf))
}

/// The consistency a read observes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consistency {
    /// A single-partition leader/lease read observes all prior commits.
    Linearizable,
    /// A snapshot read at a `CommitTs`: all versions with `ts <= CommitTs`, none
    /// after (ADR-005). Per-partition, not global.
    SnapshotAtCommitTs,
    /// A follower read bounded by a reported maximum lag.
    BoundedStale {
        /// The maximum staleness the caller accepts.
        max_lag: u64,
    },
}

/// The documented, machine-checkable replication contract for one configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsistencyContract {
    /// The replication factor.
    pub replication_factor: usize,
    /// The majority quorum size.
    pub quorum: usize,
    /// How many simultaneous replica failures remain tolerable.
    pub tolerates_replica_failures: usize,
    /// Cross-partition atomicity (2PC) holds. **`false` in Phase 1.**
    pub cross_partition_atomic: bool,
    /// A single global consensus group backs the whole database. **`false`.**
    pub global_consensus_group: bool,
    /// Replication is leaderless / last-write-wins. **`false`.**
    pub last_write_wins: bool,
    /// Durability requires a quorum commit plus fsync (not a single replica).
    pub durable_on_quorum: bool,
}

impl ConsistencyContract {
    /// The contract for a given replication factor.
    pub fn for_rf(rf: usize) -> Self {
        Self {
            replication_factor: rf,
            quorum: quorum(rf),
            tolerates_replica_failures: tolerated_replica_failures(rf),
            cross_partition_atomic: false,
            global_consensus_group: false,
            last_write_wins: false,
            durable_on_quorum: true,
        }
    }

    /// The Phase 1 default: RF=3, quorum 2, tolerating one replica failure.
    pub fn phase1_default() -> Self {
        Self::for_rf(DEFAULT_REPLICATION_FACTOR)
    }

    /// A human-readable statement of the contract, for ops documentation.
    pub fn describe(&self) -> String {
        let cross = if self.cross_partition_atomic {
            "cross-partition atomicity: yes"
        } else {
            "cross-partition atomicity: no (2PC deferred)"
        };
        let global = if self.global_consensus_group {
            "global consensus group: yes"
        } else {
            "global consensus group: no (per-partition groups)"
        };
        let lww = if self.last_write_wins {
            "replication: leaderless/LWW"
        } else {
            "replication: leader-based quorum commit"
        };
        format!(
            "RF={rf}, quorum={q} of {rf}; a write is durable once committed and fsynced on a \
             quorum; tolerates {t} simultaneous replica failure(s); single-partition leader/lease \
             reads are linearizable; follower reads are bounded-stale and report lag; {cross}; \
             {global}; {lww}",
            rf = self.replication_factor,
            q = self.quorum,
            t = self.tolerates_replica_failures,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quorum_math_is_majority() {
        assert_eq!(quorum(3), 2);
        assert_eq!(quorum(2), 2);
        assert_eq!(quorum(5), 3);
        assert_eq!(quorum(1), 1);
        assert_eq!(tolerated_replica_failures(3), 1);
        assert_eq!(tolerated_replica_failures(5), 2);
        assert_eq!(tolerated_replica_failures(1), 0);
    }

    #[test]
    fn phase1_default_states_its_limits() {
        let c = ConsistencyContract::phase1_default();
        assert_eq!(c.replication_factor, 3);
        assert_eq!(c.quorum, 2);
        assert_eq!(c.tolerates_replica_failures, 1);
        assert!(c.durable_on_quorum);
        // The things Phase 1 explicitly does not do.
        assert!(!c.cross_partition_atomic);
        assert!(!c.global_consensus_group);
        assert!(!c.last_write_wins);

        let text = c.describe();
        assert!(text.contains("RF=3"));
        assert!(text.contains("quorum=2"));
        assert!(text.contains("cross-partition atomicity: no"));
        assert!(text.contains("global consensus group: no"));
    }
}
