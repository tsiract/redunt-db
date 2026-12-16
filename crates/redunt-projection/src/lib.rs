//! ReduntDB physical projection engine (ADR-006).
//!
//! A **projection** here is a physical, persistent, independently indexed,
//! automatically maintained read model — never a virtual view
//! (`projection-engine.md` §1). This crate implements:
//!
//! - **M4.1** — a durable, versioned [catalog](catalog) of projection
//!   definitions with lifecycle states and lineage.
//! - **M4.2** — typed declarative [definitions](definition) with multi-source
//!   equi-joins, validation, and dependency-graph cycle detection.
//! - **M4.3** — consistent-snapshot [backfill](engine) into physically persisted
//!   projection records with independent indexes, published atomically.
//! - **M4.4** — [incremental maintenance](engine) driven by a durable
//!   [committed-change feed](change_feed) derived from source commits.
//! - **M4.5** — deletion/tombstone propagation and incrementally maintained
//!   [computed fields and aggregates](aggregate).
//!
//! Source records stay authoritative; a projection is repaired by re-deriving
//! from source. Projection persistence lives in its own key space
//! (`redunt_storage::keyspace::KS_PROJ_*`), never mixed with source data.

pub mod aggregate;
pub mod catalog;
pub mod change_feed;
pub mod codec;
pub mod definition;
pub mod engine;
pub mod error;
pub mod source;
pub mod storage;

pub use catalog::{CatalogEntry, ProjectionCatalog, ProjectionState};
pub use change_feed::{ChangeEvent, ChangeFeedReader, ChangeTrackingStore};
pub use definition::{
    AggFunc, Expr, FieldOrigin, IndexDef, JoinKey, LineageEntry, OutputField, ProjectionDefinition,
    ProjectionId, ProjectionKind, ProjectionName, Relation, SourceRef,
};
pub use engine::{BuildStats, LagMetadata, MaintenanceOutcome, ProjectionEngine, SyncMode};
pub use error::{Error, Result};
