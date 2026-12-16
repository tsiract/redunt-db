//! ReduntDB storage layer (ADR-001, ADR-005).
//!
//! Owns the substrate boundary: the [`StorageEngine`] trait, two backends
//! ([`MemoryStore`], [`RedbStore`]), the key-space layout, and the MVCC
//! [`RecordStore`] that maps logical records onto the substrate. Everything above
//! this crate is written against [`StorageEngine`], never a concrete engine.

pub mod engine;
pub mod error;
pub mod keyspace;
pub mod memory;
pub mod record_store;
pub mod redb_store;

pub use engine::{RangeSpec, ReadView, Stats, StorageEngine, WriteBatch};
pub use error::{Error, Result};
pub use memory::MemoryStore;
pub use record_store::RecordStore;
pub use redb_store::RedbStore;
