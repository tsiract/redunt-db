//! Structured errors for the partitioning layer.

use thiserror::Error;

use crate::ids::{NodeId, VpId};

/// Errors returned by the partitioning layer.
#[derive(Debug, Error)]
pub enum Error {
    /// A virtual-partition count of zero was requested.
    #[error("virtual partition count must be greater than zero")]
    ZeroVpCount,

    /// Placement was requested with no candidate nodes.
    #[error("no nodes available for placement")]
    NoNodes,

    /// A virtual-partition id was outside the map's `0..vp_count` range.
    #[error("virtual partition {vp} is out of range for vp_count {vp_count}")]
    VpOutOfRange { vp: VpId, vp_count: u32 },

    /// A write presented a node that is not the current owner of the VP.
    #[error("node {presented} is not the owner of {vp} (owner is {current})")]
    NotOwner {
        vp: VpId,
        presented: NodeId,
        current: NodeId,
    },

    /// A write presented a fencing epoch other than the VP's current ownership
    /// epoch. Both stale (`<`) and not-yet-active (`>`) epochs are rejected; a
    /// stale owner (`presented < current`) is the split-brain case the token
    /// exists to stop.
    #[error("epoch {presented} for {vp} is not current (current epoch {current})")]
    StaleEpoch {
        vp: VpId,
        presented: u64,
        current: u64,
    },

    /// A routing map refresh presented a topology epoch that is not newer.
    #[error("topology epoch {presented} is not newer than the held epoch {current}")]
    StaleTopology { presented: u64, current: u64 },

    /// A migration plan described a different virtual-partition count than the
    /// map it is applied to.
    #[error("migration plan vp_count {plan} does not match map vp_count {map}")]
    VpCountMismatch { plan: u32, map: u32 },

    /// A map built from explicit entries had a number of rows other than
    /// `vp_count`.
    #[error("expected {vp_count} partition entries, got {entries}")]
    EntryCountMismatch { entries: usize, vp_count: u32 },

    /// A migration plan referenced a VP outside the map.
    #[error("migration plan references {vp}, outside the map")]
    UnknownVp { vp: VpId },
}

/// Convenience alias for partitioning results.
pub type Result<T> = std::result::Result<T, Error>;
