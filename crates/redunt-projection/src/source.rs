//! Typed, bounded access to **authoritative source records** (ADR-006 §1).
//!
//! The projection engine never owns source data: it reads it, at a captured
//! snapshot or at the latest committed state, through the same MVCC record keys
//! the source transaction manager writes (`redunt_storage::keyspace`). This module
//! is the single place that knows the source key layout, so the rest of the crate
//! speaks in [`Record`]s.
//!
//! ## Snapshot boundary (M4.3)
//!
//! [`SourceReader::at`] reads the newest version with `commit_timestamp <=
//! snapshot_ts`, exactly as `redunt_tx::TransactionManager::read_at`. A backfill
//! captures one `snapshot_ts` and reads every record at it, so source writes that
//! commit *during* the backfill can never produce a mixed-snapshot result; they are
//! picked up afterwards as committed changes (M4.4).
//!
//! ## Bounded streaming scan
//!
//! [`SourceReader::scan_batch`] walks a table one **record** at a time (not one
//! version at a time), returning at most `limit` live records plus a durable
//! cursor. The caller threads the cursor back in, so an interrupted backfill
//! resumes at the exact source row it stopped on without materialising the table.

use redunt_core::record::Record;
use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::{RecordId, Value};
use redunt_storage::keyspace::{
    parse_record_version_key, prefix_upper_bound, record_prefix, record_version_key,
};
use redunt_storage::{RangeSpec, StorageEngine};

use crate::error::Result;

/// A bounded batch of live source records plus the cursor to resume after.
#[derive(Clone, Debug, Default)]
pub struct SourceBatch {
    /// Live (non-tombstone) records, in ascending record-id order.
    pub records: Vec<Record>,
    /// Pass as the `after` argument of the next [`SourceReader::scan_batch`]; `None`
    /// once the table is exhausted.
    pub cursor: Option<RecordId>,
}

/// Reads authoritative source records from a shared [`StorageEngine`].
pub struct SourceReader<'a, S: StorageEngine> {
    engine: &'a S,
}

impl<'a, S: StorageEngine> SourceReader<'a, S> {
    /// Wrap the shared substrate.
    pub fn new(engine: &'a S) -> Self {
        SourceReader { engine }
    }

    /// The newest committed version of `id`, or `None` if absent/tombstoned.
    pub fn latest(&self, table_id: u64, id: &RecordId) -> Result<Option<Record>> {
        self.version_at(table_id, id, None)
    }

    /// The version of `id` visible at `snapshot_ts` (`commit_timestamp <=
    /// snapshot_ts`), or `None` if absent/tombstoned.
    pub fn at(&self, table_id: u64, id: &RecordId, snapshot_ts: u64) -> Result<Option<Record>> {
        self.version_at(table_id, id, Some(snapshot_ts))
    }

    fn version_at(
        &self,
        table_id: u64,
        id: &RecordId,
        snapshot_ts: Option<u64>,
    ) -> Result<Option<Record>> {
        let prefix = record_prefix(table_id, id);
        let Some(end) = prefix_upper_bound(&prefix) else {
            return Ok(None);
        };
        let start = match snapshot_ts {
            Some(ts) => record_version_key(table_id, id, ts),
            None => prefix,
        };
        let entries = self.engine.scan(&RangeSpec::bounded(start, end, 1))?;
        match entries.into_iter().next() {
            Some((_, value)) => {
                let record = Record::decode(&value)?;
                Ok((!record.is_tombstone()).then_some(record))
            }
            None => Ok(None),
        }
    }

    /// Scan up to `limit` live records of `table_id`, resuming after `after`.
    ///
    /// Each iteration reads exactly one record's newest version (bounded memory),
    /// then jumps past that record's whole version chain. Tombstoned records are
    /// skipped but still advance the cursor.
    pub fn scan_batch(
        &self,
        table_id: u64,
        after: Option<&RecordId>,
        limit: usize,
    ) -> Result<SourceBatch> {
        if limit == 0 {
            return Ok(SourceBatch::default());
        }
        let mut start = match after {
            Some(id) => match prefix_upper_bound(&record_prefix(table_id, id)) {
                Some(bound) => bound,
                None => return Ok(SourceBatch::default()),
            },
            None => record_prefix(table_id, &RecordId::from_bytes([0; 16])),
        };
        // The start prefix for a fresh scan is the table prefix (shorter than any id
        // prefix), so trim the placeholder id when `after` is None.
        if after.is_none() {
            start = vec![redunt_storage::keyspace::KS_RECORD];
            redunt_core::codec::write_uvarint(&mut start, table_id);
        }

        let mut records = Vec::new();
        let mut last: Option<RecordId> = None;
        let mut exhausted = false;
        for _ in 0..limit {
            let entries = self.engine.scan(&RangeSpec::from(start.clone(), 1))?;
            let Some((key, value)) = entries.into_iter().next() else {
                exhausted = true;
                break;
            };
            let Some((tid, id, _ts)) = parse_record_version_key(&key) else {
                exhausted = true;
                break;
            };
            if tid != table_id {
                exhausted = true;
                break;
            }
            let record = Record::decode(&value)?;
            if !record.is_tombstone() {
                records.push(record);
            }
            last = Some(id);
            match prefix_upper_bound(&record_prefix(table_id, &id)) {
                Some(bound) => start = bound,
                None => {
                    exhausted = true;
                    break;
                }
            }
        }
        Ok(SourceBatch {
            records,
            cursor: if exhausted { None } else { last },
        })
    }
}

/// The value of `column` on `record`, treating [`ID_COLUMN`] as the record id.
pub fn field_value(record: &Record, column: ColumnId) -> Option<Value> {
    if column == ID_COLUMN {
        return Some(Value::Uuid(record.id.to_uuid()));
    }
    record.field(column).cloned()
}

/// The record id referenced by a UUID field, if present and a UUID.
///
/// Used to resolve a foreign key (the `VIA` path) from a child source record to
/// its parent's id. Returns `None` for absent/NULL/non-UUID values.
pub fn uuid_field(record: &Record, column: ColumnId) -> Option<RecordId> {
    match field_value(record, column) {
        Some(Value::Uuid(u)) => Some(RecordId::from_uuid(u)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::schema::ColumnId;
    use redunt_storage::MemoryStore;
    use redunt_storage::RecordStore;

    fn fields(name: &str, age: i64) -> Vec<(ColumnId, Value)> {
        vec![
            (ColumnId(2), Value::String(name.into())),
            (ColumnId(3), Value::Int(age)),
        ]
    }

    #[test]
    fn latest_and_snapshot_reads() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 7);
        let id = rs.insert(fields("a", 1)).unwrap();
        let first_ts = rs.get(id).unwrap().unwrap().commit_timestamp;
        rs.update(id, fields("b", 2)).unwrap();

        let reader = SourceReader::new(&store);
        assert_eq!(
            reader.latest(7, &id).unwrap().unwrap().field(ColumnId(3)),
            Some(&Value::Int(2))
        );
        // As of the first version, age must still be 1.
        assert_eq!(
            reader
                .at(7, &id, first_ts)
                .unwrap()
                .unwrap()
                .field(ColumnId(3)),
            Some(&Value::Int(1))
        );
    }

    #[test]
    fn bounded_scan_streams_by_record_and_resumes() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 3);
        let mut ids = Vec::new();
        for i in 0..5 {
            ids.push(rs.insert(fields("n", i)).unwrap());
        }
        // Give one record several versions; the scan must emit it once.
        rs.update(ids[0], fields("n", 100)).unwrap();

        let reader = SourceReader::new(&store);
        let mut seen = Vec::new();
        let mut cursor: Option<RecordId> = None;
        loop {
            let batch = reader.scan_batch(3, cursor.as_ref(), 2).unwrap();
            for r in &batch.records {
                seen.push(r.id);
            }
            match batch.cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        // Every inserted id appears exactly once, in id order.
        assert_eq!(seen, ids);
    }

    #[test]
    fn scan_of_empty_table_exhausts_immediately() {
        let store = MemoryStore::new();
        let reader = SourceReader::new(&store);
        let batch = reader.scan_batch(9, None, 4).unwrap();
        assert!(batch.records.is_empty());
        assert!(batch.cursor.is_none());
    }
}
