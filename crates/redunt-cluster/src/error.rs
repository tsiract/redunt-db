//! Structured errors for the cluster control plane (WS9/M9).

use redunt_partition::NodeId;
use thiserror::Error;

/// Errors returned by the cluster control plane.
#[derive(Debug, Error)]
pub enum Error {
    /// A placement was requested for a cluster with no members.
    #[error("the cluster has no member nodes")]
    EmptyCluster,

    /// A node was added that is already a member.
    #[error("node {node} is already a cluster member")]
    DuplicateNode { node: NodeId },

    /// An operation referenced a node that is not a member.
    #[error("node {node} is not a cluster member")]
    UnknownNode { node: NodeId },

    /// Removing the sole member would leave the cluster unowned.
    #[error("cannot remove node {node}: it is the last cluster member")]
    LastMember { node: NodeId },

    /// A virtual-partition count of zero was requested.
    #[error("virtual partition count must be greater than zero")]
    ZeroVpCount,

    /// A replication factor of zero was requested.
    #[error("replication factor must be greater than zero")]
    ZeroReplicationFactor,

    /// A rebalance was applied before its migrations completed — the ordering
    /// that keeps the epoch bump (the fencing cut-over) *after* catch-up.
    #[error("rebalance from topology epoch {from_epoch} cannot be applied before its migrations complete")]
    RebalanceIncomplete { from_epoch: u64 },

    /// A table was already registered in the catalog.
    #[error("table {name:?} is already registered")]
    DuplicateTable { name: String },

    /// A projection was already registered in the catalog.
    #[error("projection {name:?} is already registered")]
    DuplicateProjection { name: String },

    /// An error from the partitioning layer.
    #[error(transparent)]
    Partition(#[from] redunt_partition::Error),
}

/// Convenience alias for cluster results.
pub type Result<T> = std::result::Result<T, Error>;
