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
}

/// Convenience alias for replication results.
pub type Result<T> = std::result::Result<T, Error>;
