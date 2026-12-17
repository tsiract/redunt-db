//! Snapshot-aware reads of authoritative records from the substrate.
//!
//! The query layer never owns data: it reads the same MVCC version chains the
//! source transaction manager writes (`redunt_storage::keyspace`) and resolves a
//! record either at the **latest** committed state or **as of** a pinned snapshot
//! `CommitTs` (`commit_timestamp <= snapshot_ts`), matching
//! `redunt_tx::TransactionManager::read_at` and the projection `SourceReader`.
//!
//! A scan walks a table **one record at a time** (skipping whole version chains),
//! so scanning is bounded by the batch size, not the table size.

use redunt_core::codec::write_uvarint;
use redunt_core::record::Record;
use redunt_core::RecordId;
use redunt_storage::keyspace::{
    parse_record_version_key, prefix_upper_bound, record_prefix, record_version_key, KS_RECORD,
};
use redunt_storage::{RangeSpec, StorageEngine};

use crate::error::Result;

/// A bounded batch of live records plus the cursor to resume after it.
#[derive(Clone, Debug, Default)]
pub struct ScanBatch {
    /// Live (non-tombstone) records, in ascending record-id order.
    pub records: Vec<Record>,
    /// Pass as `after` on the next scan; `None` once the table is exhausted.
    pub cursor: Option<RecordId>,
    /// Version-chain entries examined (includes tombstoned records).
    pub scanned: usize,
}

/// Reads authoritative records from a shared [`StorageEngine`].
pub struct RowReader<'a, S: StorageEngine> {
    engine: &'a S,
}

impl<'a, S: StorageEngine> RowReader<'a, S> {
    /// Wrap the substrate.
    pub fn new(engine: &'a S) -> Self {
        RowReader { engine }
    }

    /// The newest committed version of `id`, or `None` if absent/tombstoned.
    pub fn latest(&self, table_id: u64, id: &RecordId) -> Result<Option<Record>> {
        self.version_at(table_id, id, None)
    }

    /// The version of `id` visible at `snapshot_ts`, or `None` if absent/tombstoned.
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
        // A version chain is newest-first (inverted `commit_ts`), so the first entry
        // at or after the snapshot key is the correct visible version.
        let entries = self.engine.scan(&RangeSpec::bounded(start, end, 1))?;
        match entries.into_iter().next() {
            Some((_, value)) => {
                let record = Record::decode(&value)?;
                Ok((!record.is_tombstone()).then_some(record))
            }
            None => Ok(None),
        }
    }

    /// Scan up to `limit` live records of `table_id`, resuming after `cursor`.
    ///
    /// When `snapshot_ts` is `Some`, each record is resolved at that snapshot (so a
    /// concurrent commit cannot leak into a pinned scan); otherwise the newest
    /// committed version is used.
    pub fn scan(
        &self,
        table_id: u64,
        cursor: Option<&RecordId>,
        limit: usize,
        snapshot_ts: Option<u64>,
    ) -> Result<ScanBatch> {
        if limit == 0 {
            return Ok(ScanBatch::default());
        }
        let mut start = match cursor {
            Some(id) => match prefix_upper_bound(&record_prefix(table_id, id)) {
                Some(bound) => bound,
                None => return Ok(ScanBatch::default()),
            },
            None => {
                let mut s = vec![KS_RECORD];
                write_uvarint(&mut s, table_id);
                s
            }
        };

        let mut records = Vec::new();
        let mut last: Option<RecordId> = None;
        let mut scanned = 0usize;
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
            scanned += 1;
            match snapshot_ts {
                Some(ts) => {
                    if let Some(record) = self.version_at(table_id, &id, Some(ts))? {
                        records.push(record);
                    }
                }
                None => {
                    let record = Record::decode(&value)?;
                    if !record.is_tombstone() {
                        records.push(record);
                    }
                }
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
        Ok(ScanBatch {
            records,
            cursor: if exhausted { None } else { last },
            scanned,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::schema::ColumnId;
    use redunt_core::Value;
    use redunt_storage::{MemoryStore, RecordStore};

    fn fields(i: i64) -> Vec<(ColumnId, Value)> {
        vec![(ColumnId(2), Value::Int(i))]
    }

    #[test]
    fn latest_at_and_scan() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 5);
        let a = rs.insert(fields(1)).unwrap();
        let b = rs.insert(fields(2)).unwrap();
        let first_ts = rs.get(a).unwrap().unwrap().commit_timestamp;
        rs.update(a, fields(9)).unwrap();

        let r = RowReader::new(&store);
        assert_eq!(
            r.latest(5, &a).unwrap().unwrap().field(ColumnId(2)),
            Some(&Value::Int(9))
        );
        assert_eq!(
            r.at(5, &a, first_ts).unwrap().unwrap().field(ColumnId(2)),
            Some(&Value::Int(1))
        );
        let batch = r.scan(5, None, 10, None).unwrap();
        let ids: Vec<RecordId> = batch.records.iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![a, b]);
    }

    #[test]
    fn scan_resumes_with_cursor() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 2);
        let ids: Vec<RecordId> = (0..5).map(|i| rs.insert(fields(i)).unwrap()).collect();
        let r = RowReader::new(&store);
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let batch = r.scan(2, cursor.as_ref(), 2, None).unwrap();
            for rec in &batch.records {
                seen.push(rec.id);
            }
            match batch.cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(seen, ids);
    }
}
