//! Identifiers for the partitioning layer.

/// The default number of virtual partitions (ADR-007: fixed count, candidate
/// 4096, **independent of node count**).
pub const DEFAULT_VP_COUNT: u32 = 4096;

/// The default replication factor for replica placement (ADR-007: RF = 3).
///
/// This is *placement* intent only: the partitioning layer records which nodes
/// are intended to host each virtual partition's replicas. It does **not**
/// implement replication (that is WS8/M8).
pub const DEFAULT_REPLICATION_FACTOR: usize = 3;

/// A physical node in the cluster.
///
/// A node id is a stable identifier supplied by the control plane; it is *not*
/// derived from a record id, a partition key, or a network address (ADR-007).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u64);

impl NodeId {
    /// Construct a node id.
    pub const fn new(id: u64) -> Self {
        NodeId(id)
    }

    /// The raw numeric id.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "node-{}", self.0)
    }
}

/// A virtual partition id, in `0..vp_count`.
///
/// A virtual partition is a *logical* slot — the unit of placement, ownership,
/// and (in M8) replication. It is not a node and not a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VpId(pub u32);

impl VpId {
    /// Construct a virtual-partition id.
    pub const fn new(id: u32) -> Self {
        VpId(id)
    }

    /// The raw numeric id.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for VpId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "vp-{}", self.0)
    }
}
