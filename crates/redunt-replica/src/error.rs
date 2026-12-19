//! Structured errors for the replication feasibility harness.

use redunt_partition::{NodeId, VpId};
use thiserror::Error;

/// Errors returned by the replication layer.
///
/// These are *programming and invariant* errors. A write that fails to reach a
/// quorum is **not** an error here — it is an honest [`crate::Commit::Pending`]
/// outcome — because "no quorum" is an expected runtime condition, not a bug.
#[derive(Debug, Error)]
pub enum Error {
    /// A replication factor of zero was requested.
    #[error("replication factor must be greater than zero")]
    ZeroReplicationFactor,

    /// A node id of zero was requested; the Raft protocol reserves `0`.
    #[error("node id must be greater than zero")]
    ZeroNodeId,

    /// No replica in the group currently holds the leader role.
    #[error("partition {vp} has no leader")]
    NoLeader { vp: VpId },

    /// The same node was placed twice in one replica group.
    #[error("node {node} appears more than once in the replica set")]
    DuplicateNode { node: NodeId },

    /// An operation referenced a node that is not a member of the group.
    #[error("node {node} is not a member of the replica group")]
    UnknownNode { node: NodeId },

    /// A write was proposed to a node that is not the group's leader.
    #[error("node {node} is not the leader of {vp} (leader is {leader})")]
    NotLeader {
        vp: VpId,
        node: NodeId,
        leader: NodeId,
    },

    /// The leader itself is marked failed, so it cannot accept a proposal.
    #[error("leader {node} is not alive")]
    LeaderDown { node: NodeId },

    /// A log entry was requested outside the retained (non-compacted) range.
    #[error("log index {index} is outside the retained range [{first}, {last}]")]
    IndexOutOfRange { index: u64, first: u64, last: u64 },

    /// Compaction was requested beyond the group's committed index.
    #[error("cannot compact vp {vp} up to index {upto}: committed index is only {commit_index}")]
    CompactBeyondCommit {
        vp: VpId,
        upto: u64,
        commit_index: u64,
    },

    /// The underlying consensus library (`etcd-io/raft`) reported an error.
    #[error("raft: {0}")]
    Consensus(#[from] raft::Error),

    /// A durable-store I/O operation failed.
    #[error("raft store io: {0}")]
    StoreIo(#[source] std::io::Error),

    /// A durable-store file declared a magic/version this build does not know.
    #[error("raft {file} has an unsupported format (magic/version {version})")]
    StoreFormat { file: &'static str, version: u64 },

    /// A durable-store file failed its integrity check (bad CRC or a shape the
    /// reader cannot trust). Never silently ignored — a corrupt store is fatal
    /// for that replica.
    #[error("raft {file} is corrupt: {reason}")]
    StoreCorrupt { file: &'static str, reason: String },

    /// The Raft log has a mid-log hole (a corrupt frame with valid frames after
    /// it). Distinct from a torn tail, which is *recovered* by truncation.
    #[error("raft log corrupt at offset {offset}: {reason}")]
    LogCorrupt { offset: u64, reason: String },

    /// An append tried to overwrite entries that have already been compacted.
    #[error("raft append at index {index} is below the compacted boundary {first_index}")]
    AppendCompacted { index: u64, first_index: u64 },

    /// An append would leave a gap in the log.
    #[error("raft append at index {index} follows a gap after index {last_index}")]
    AppendGap { index: u64, last_index: u64 },

    /// Compaction was requested beyond what the store retains.
    #[error("cannot compact raft log to {index}: last retained index is {last_index}")]
    CompactBeyondLog { index: u64, last_index: u64 },

    /// A persistence step failed while draining a replica's `Ready`. The `Ready`
    /// was **not** advanced, so no durability is claimed for it.
    #[error("persisting raft state for partition {vp} failed: {source}")]
    Persist {
        vp: VpId,
        #[source]
        source: Box<Error>,
    },
}

/// Convenience alias for replication results.
pub type Result<T> = std::result::Result<T, Error>;
