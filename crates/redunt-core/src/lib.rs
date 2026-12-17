//! ReduntDB core vocabulary.
//!
//! This crate owns the *logical record model* and its *physical encoding*, and
//! nothing else: record identifiers (ADR-002), the typed [`Value`] model, schemas,
//! and the compact binary record codec (ADR-003, format v1). It is deliberately
//! dependency-light and performs no IO, so every other crate can speak this
//! vocabulary without pulling in storage or distribution concerns.

pub mod codec;
pub mod error;
pub mod fault;
pub mod id;
pub mod record;
pub mod schema;
pub mod value;

pub use error::{Error, Result};
pub use id::RecordId;
pub use record::{Record, FLAG_HAS_METADATA, FLAG_HAS_OVERFLOW, FLAG_TOMBSTONE, FORMAT_VERSION};
pub use schema::{Column, ColumnId, ColumnType, Schema};
pub use value::Value;
