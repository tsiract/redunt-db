//! Secondary-index registry and commit-time maintenance for the transaction
//! manager (ADR-004 IDX-4).
//!
//! A secondary index is an **independent storage structure** whose entries live
//! in the `KS_INDEX` keyspace of the same engine as the record versions. This
//! module gives the manager two things:
//!
//! - a **durable registry** of the indexes declared on a table, persisted in the
//!   catalog keyspace so the set survives a restart and is reloaded on open; and
//! - the **commit-time maintenance** that turns one record's version transition
//!   (insert / update / delete) into the index-entry puts and deletes that must be
//!   applied atomically with the record version.
//!
//! The maintenance output is a `WriteOp` list. The manager appends those ops to
//! the transaction's write-ahead-log frames *and* to the substrate batch, so a
//! crash can never leave an index entry divergent from the record version that
//! produced it — recovery replays the index ops identically (IDX-4).

use std::collections::BTreeMap;

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_index::{HashIndex, Index, IndexKey, IndexKind, OrderedIndex};
use redunt_storage::keyspace::{prefix_upper_bound, KS_CATALOG, KS_INDEX};
use redunt_storage::{RangeSpec, StorageEngine};

use crate::error::{Result, TxError};

/// Catalog entity discriminator for a secondary-index definition.
///
/// Kept distinct from the server's table-registration entity so that a scan of
/// the catalog never confuses an index definition for a table name.
const ENTITY_INDEX: u64 = 2;

/// A persisted secondary-index definition the manager maintains at commit time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexConfig {
    /// Stable numeric id; namespaces the index's entries.
    pub index_id: u64,
    /// Ordered (range/prefix) or hash (equality) structure.
    pub kind: IndexKind,
    /// Indexed columns, leading component first.
    pub columns: Vec<ColumnId>,
}

/// One physical write a commit produces: a put or a delete of an exact key.
///
/// A single commit's ops are applied to the write-ahead log and the substrate in
/// the same order, so the two never diverge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WriteOp {
    /// Insert/replace `key` with `value`.
    Put(Vec<u8>, Vec<u8>),
    /// Remove `key`.
    Delete(Vec<u8>),
}

/// The prefix of every index-definition key for `table_id`:
/// `KS_CATALOG || varint(ENTITY_INDEX) || varint(table_id)`.
fn definitions_prefix(table_id: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + 5 + 5);
    key.push(KS_CATALOG);
    write_uvarint(&mut key, ENTITY_INDEX);
    write_uvarint(&mut key, table_id);
    key
}

/// The catalog key for `table_id`'s index `index_id`.
fn definition_key(table_id: u64, index_id: u64) -> Vec<u8> {
    let mut key = definitions_prefix(table_id);
    write_uvarint(&mut key, index_id);
    key
}

/// Encode an index definition's kind and columns (its catalog value).
fn encode_config(cfg: &IndexConfig) -> Vec<u8> {
    let mut value = Vec::with_capacity(2 + cfg.columns.len() * 5);
    value.push(match cfg.kind {
        IndexKind::Hash => 0,
        IndexKind::Ordered => 1,
    });
    write_uvarint(&mut value, cfg.columns.len() as u64);
    for column in &cfg.columns {
        write_uvarint(&mut value, u64::from(column.0));
    }
    value
}

/// Decode a catalog value produced by [`encode_config`].
fn decode_config(index_id: u64, value: &[u8]) -> Result<IndexConfig> {
    let kind = match value.first() {
        Some(0) => IndexKind::Hash,
        Some(1) => IndexKind::Ordered,
        other => {
            return Err(TxError::Catalog(format!(
                "invalid kind byte {other:?} for index {index_id}"
            )))
        }
    };
    let mut pos = 1;
    let count = read_uvarint(value, &mut pos)
        .map_err(|e| TxError::Catalog(format!("index {index_id} column count: {e}")))?;
    let mut columns = Vec::with_capacity(count.min(64) as usize);
    for _ in 0..count {
        let raw = read_uvarint(value, &mut pos)
            .map_err(|e| TxError::Catalog(format!("index {index_id} column id: {e}")))?;
        let column = u32::try_from(raw)
            .map_err(|_| TxError::Catalog(format!("index {index_id} column id {raw} too large")))?;
        columns.push(ColumnId(column));
    }
    Ok(IndexConfig {
        index_id,
        kind,
        columns,
    })
}

/// Load every index definition declared for `table_id` from the catalog.
pub(crate) fn load<S: StorageEngine>(
    engine: &S,
    table_id: u64,
) -> Result<BTreeMap<u64, IndexConfig>> {
    let prefix = definitions_prefix(table_id);
    let end = prefix_upper_bound(&prefix)
        .ok_or_else(|| TxError::Catalog("index catalog prefix has no upper bound".into()))?;
    let mut indexes = BTreeMap::new();
    for (key, value) in engine.scan(&RangeSpec::bounded(prefix.clone(), end, usize::MAX))? {
        let mut pos = prefix.len();
        let index_id = read_uvarint(&key, &mut pos)
            .map_err(|e| TxError::Catalog(format!("index id in catalog key: {e}")))?;
        indexes.insert(index_id, decode_config(index_id, &value)?);
    }
    Ok(indexes)
}

/// The catalog write that persists `cfg` for `table_id`.
pub(crate) fn definition_put(table_id: u64, cfg: &IndexConfig) -> WriteOp {
    WriteOp::Put(definition_key(table_id, cfg.index_id), encode_config(cfg))
}

/// The catalog delete that removes index `index_id` for `table_id`.
pub(crate) fn definition_delete(table_id: u64, index_id: u64) -> WriteOp {
    WriteOp::Delete(definition_key(table_id, index_id))
}

/// The scan range covering every entry belonging to `index_id`.
pub(crate) fn entries_range(index_id: u64) -> RangeSpec {
    let mut prefix = Vec::with_capacity(1 + 5);
    prefix.push(KS_INDEX);
    write_uvarint(&mut prefix, index_id);
    match prefix_upper_bound(&prefix) {
        Some(end) => RangeSpec::bounded(prefix, end, usize::MAX),
        None => RangeSpec::from(prefix, usize::MAX),
    }
}

/// Append the index-entry maintenance for one record's version transition.
///
/// `old_fields` is the field set of the version visible at the transaction's
/// snapshot (whose entries must be removed), or `None` when the record had no live
/// version; `new_fields` is the version being written, or `None` for a tombstone.
/// A column absent from a field set is indexed as `NULL`, exactly as the query
/// executor resolves a missing column, so the index and the residual filter agree.
pub(crate) fn maintain(
    indexes: &[IndexConfig],
    id: &RecordId,
    old_fields: Option<&[(ColumnId, Value)]>,
    new_fields: Option<&[(ColumnId, Value)]>,
    ops: &mut Vec<WriteOp>,
) -> Result<()> {
    for cfg in indexes {
        let old_key = match old_fields {
            Some(fields) => Some(canonical_key(cfg, fields)?),
            None => None,
        };
        let new_key = match new_fields {
            Some(fields) => Some(canonical_key(cfg, fields)?),
            None => None,
        };
        // An unchanged indexed value needs no index write at all.
        if old_key == new_key {
            continue;
        }
        if let Some(key) = &old_key {
            ops.push(WriteOp::Delete(entry(cfg, key, id).0));
        }
        if let Some(key) = &new_key {
            let (entry_key, entry_value) = entry(cfg, key, id);
            ops.push(WriteOp::Put(entry_key, entry_value));
        }
    }
    Ok(())
}

/// The canonical composite key of `cfg`'s columns over `fields`.
fn canonical_key(cfg: &IndexConfig, fields: &[(ColumnId, Value)]) -> Result<Vec<u8>> {
    let mut key = IndexKey::new();
    for column in &cfg.columns {
        let value = fields
            .iter()
            .find_map(|(c, v)| (*c == *column).then_some(v.clone()))
            .unwrap_or(Value::Null);
        key.push(&value)?;
    }
    Ok(key.into_bytes())
}

/// The physical `(entry_key, value)` for `(canonical, rec)` under `cfg`.
fn entry(cfg: &IndexConfig, canonical: &[u8], rec: &RecordId) -> (Vec<u8>, Vec<u8>) {
    match cfg.kind {
        IndexKind::Ordered => OrderedIndex::new(cfg.index_id).entry(canonical, rec),
        IndexKind::Hash => HashIndex::new(cfg.index_id).entry(canonical, rec),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(index_id: u64, kind: IndexKind, columns: &[u32]) -> IndexConfig {
        IndexConfig {
            index_id,
            kind,
            columns: columns.iter().map(|c| ColumnId(*c)).collect(),
        }
    }

    #[test]
    fn config_roundtrips_through_the_catalog_value() {
        let original = cfg(7, IndexKind::Ordered, &[2, 3]);
        let decoded = decode_config(7, &encode_config(&original)).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn maintain_puts_on_insert_and_deletes_on_tombstone() {
        let indexes = vec![cfg(1, IndexKind::Ordered, &[2])];
        let id = RecordId::from_bytes([0x11; 16]);
        let fields = vec![(ColumnId(2), Value::Int(5))];

        // Insert: one put, no delete.
        let mut ops = Vec::new();
        maintain(&indexes, &id, None, Some(&fields), &mut ops).unwrap();
        assert!(matches!(ops.as_slice(), [WriteOp::Put(_, _)]));

        // Delete: one delete, no put.
        let mut ops = Vec::new();
        maintain(&indexes, &id, Some(&fields), None, &mut ops).unwrap();
        assert!(matches!(ops.as_slice(), [WriteOp::Delete(_)]));
    }

    #[test]
    fn unchanged_indexed_value_writes_nothing() {
        let indexes = vec![cfg(1, IndexKind::Ordered, &[2])];
        let id = RecordId::from_bytes([0x22; 16]);
        let fields = vec![(ColumnId(2), Value::Int(5))];
        let mut ops = Vec::new();
        maintain(&indexes, &id, Some(&fields), Some(&fields), &mut ops).unwrap();
        assert!(
            ops.is_empty(),
            "same value must not churn the index: {ops:?}"
        );
    }

    #[test]
    fn changed_indexed_value_replaces_the_entry() {
        let indexes = vec![cfg(1, IndexKind::Hash, &[2])];
        let id = RecordId::from_bytes([0x33; 16]);
        let old = vec![(ColumnId(2), Value::Int(5))];
        let new = vec![(ColumnId(2), Value::Int(6))];
        let mut ops = Vec::new();
        maintain(&indexes, &id, Some(&old), Some(&new), &mut ops).unwrap();
        assert!(matches!(
            ops.as_slice(),
            [WriteOp::Delete(_), WriteOp::Put(_, _)]
        ));
    }

    #[test]
    fn unindexable_value_is_a_typed_error() {
        let indexes = vec![cfg(1, IndexKind::Ordered, &[2])];
        let id = RecordId::from_bytes([0x44; 16]);
        let fields = vec![(ColumnId(2), Value::Json(serde_json::json!({"a": 1})))];
        let mut ops = Vec::new();
        let err = maintain(&indexes, &id, None, Some(&fields), &mut ops).unwrap_err();
        assert!(matches!(err, TxError::Index(_)), "got {err:?}");
    }
}
