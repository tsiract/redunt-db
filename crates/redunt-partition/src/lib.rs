//! ReduntDB distributed partitioning (ADR-007, WS7/M7).
//!
//! This crate owns the **routing substrate** that keeps record identity, routing,
//! ownership, and physical location separate:
//!
//! ```text
//! partition key --hash%vp_count--> virtual partition --placement--> owner node
//! ```
//!
//! * [`keys`] — a key maps to a **fixed** virtual-partition slot (`hash % vp_count`,
//!   never `hash % node_count`); colocation and bucketing are expressed here.
//! * [`placement`] — **rendezvous (HRW)** placement chooses a VP's owner from the
//!   current member set, moving only ~`1/(N+1)` of VPs on a membership change.
//! * [`map`] — the epoch-stamped [`PartitionMap`] (`vp -> owner`) with
//!   **ownership epochs** and **fencing tokens** guarding migration.
//! * [`router`] — a cached map with **topology-epoch**-guarded refresh for the
//!   hot path.
//! * [`migration`] — a local **migration simulator** that reports which whole VPs
//!   a rebalance moves (the Experiment 7 analysis).
//!
//! ## Scope (Phase 0 / M7)
//!
//! Everything here is deterministic, dependency-light (only `thiserror`), and
//! does no IO. It is the *placement/routing* layer only: it computes and records
//! intended replica placement but implements **no** replication (no Raft, no log
//! shipping, no quorum) — that is WS8/M8 — and **no** distributed transactions
//! (deferred, ADR-005). Automatic hotspot detection/live splitting is a roadmap
//! item; this crate provides the manual/monitored path and its analysis.

pub mod error;
pub mod hash;
pub mod ids;
pub mod keys;
pub mod map;
pub mod migration;
pub mod placement;
pub mod router;

pub use error::{Error, Result};
pub use hash::{fnv1a_64, hash2, hash_bytes, mix64};
pub use ids::{NodeId, VpId, DEFAULT_REPLICATION_FACTOR, DEFAULT_VP_COUNT};
pub use keys::{bucket_for, vp_for_key, PartitionKey};
pub use map::{FenceToken, PartitionEntry, PartitionMap, PartitionState};
pub use migration::{estimate_records_moved, plan_between, plan_rebalance, MigrationPlan, VpMove};
pub use placement::Rendezvous;
pub use router::{Refresh, Router};
