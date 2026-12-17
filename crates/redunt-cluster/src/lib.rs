//! ReduntDB cluster management (ADR-007 §3.5, WS9/M9).
//!
//! This crate is the **control plane**: the small, authoritative service that
//! owns cluster metadata — node membership with failure domains, replica
//! placement, partition ownership, rebalancing, and the schema/projection
//! catalog — and streams an epoch-stamped [`PartitionMap`] to the data plane.
//!
//! Its defining property is **separation from the data plane** (WS9 acceptance
//! 3): the ordinary write path reads a *cached, immutable* map snapshot
//! ([`ControlPlane::view`]) and never contacts this service. Membership changes
//! are rare, planned events that produce a [`Rebalance`] here, not work on the
//! hot path.
//!
//! ```text
//!   node join/leave ─► Membership ─► Allocator ─► target PartitionMap
//!                                          │              │
//!                                     Rebalance      epoch bump (fencing)
//!                                (Snapshot → CatchUp → EpochBump → Activate → Retire)
//! ```
//!
//! ## Modules
//!
//! * [`membership`] — the member set and each node's failure domain.
//! * [`allocator`] — placement whose **replica sets spread across failure
//!   domains** (WS9 acceptance 2), reusing WS7's rendezvous owner selection.
//! * [`rebalance`] — a node join/leave becomes a whole-VP move set driven
//!   through the ordered, safe lifecycle (WS9 acceptance 1), reusing WS7's
//!   epoch/fencing map.
//! * [`catalog`] — the versioned table/projection metadata registry.
//!
//! ## Honesty boundary (M9)
//!
//! The control plane is **not** itself replicated here. WS9's deliverable says
//! its state is "replicated via the same Raft machinery" as the data plane,
//! which per `replication.md` §10 is deferred to an established library (the
//! Experiment 8 spike). This crate provides the control-plane *model* —
//! membership, domain-aware placement, the safe migration ordering, the catalog
//! — and the immutable-map-snapshot discipline that keeps it off the write path.
//! It performs **no** IO, ships **no** bytes, and implements **no** replication,
//! **no** distributed transactions, and **no** hotspot auto-splitting.

pub mod allocator;
pub mod catalog;
pub mod error;
pub mod membership;
pub mod rebalance;

pub use allocator::{Allocation, Allocator, VpPlacement};
pub use catalog::{Catalog, ProjectionMeta, TableMeta};
pub use error::{Error, Result};
pub use membership::{FailureDomain, Member, Membership};
pub use rebalance::{ControlPlane, MigrationPhase, Rebalance, VpMigration};

// The identity / routing types a control-plane caller needs, re-exported so the
// crate's public API is self-contained.
pub use redunt_partition::{NodeId, PartitionMap, Refresh, Router, VpId};
