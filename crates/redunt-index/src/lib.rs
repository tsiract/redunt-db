//! ReduntDB indexing layer (ADR-004).
//!
//! Owns the **canonical, order-preserving [`IndexKey`] codec** — the single
//! definition of index-key ordering and equality shared by every index kind — and
//! the Phase 0 index implementations ([`OrderedIndex`], [`HashIndex`]) plus the
//! primary-id key function. Indexes are independent storage structures maintained
//! at commit time over the [`redunt_storage::StorageEngine`] substrate; this crate
//! never sees the record encoding.

pub mod error;
pub mod index_key;
pub mod indexes;

pub use error::{Error, Result};
pub use index_key::{decode_components, encode_value, write_component, Direction, IndexKey};
pub use indexes::{
    fnv1a_64, hash_lookup, ordered_lookup, ordered_prefix_scan, ordered_range, primary_id_key,
    HashIndex, Index, IndexKind, OrderedIndex,
};
