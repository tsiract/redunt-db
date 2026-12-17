//! The durable committed-change feed (M4.4, `projection-engine.md` §4, ADR-006 §4.2).
//!
//! Projection maintenance must consume **committed source changes only**, and must
//! never silently lose one. Rather than have a projection worker parse the private
//! WAL internals, the feed is derived from the source commit itself: a
//! [decorating engine](ChangeTrackingStore) wraps the shared substrate, inspects
//! each commit's keys, and appends a [change entry](ChangeEvent) into the
//! `KS_PROJ_CHANGE` key space **inside the same atomic batch** as the source
//! write. A committed source change therefore has exactly one durable feed entry,
//! or none — never a source commit without its change.
//!
//! Entries are keyed `[KS_PROJ_CHANGE, be64(commit_ts), varint(table_id), id(16)]`
//! ([`crate::storage::change_key`]), so a forward scan visits them in commit
//! order. [`ChangeFeedReader`] scans that order from a durable cursor.

use redunt_core::record::Record;
use redunt_core::RecordId;
use redunt_storage::keyspace::parse_record_version_key;
use redunt_storage::{RangeSpec, ReadView, StorageEngine, WriteBatch};

use crate::error::Result;
use crate::storage;

/// One committed change observed from the durable feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChangeEvent {
    /// The commit timestamp of the transaction that produced the change.
    pub commit_ts: u64,
    /// The authoritative source table the record belongs to.
    pub table_id: u64,
    /// The changed record id.
    pub record_id: RecordId,
    /// Whether the change left the record deleted (a tombstone version).
    pub tombstone: bool,
}

impl ChangeEvent {
    /// Whether this change represents a logical delete.
    pub fn is_delete(&self) -> bool {
        self.tombstone
    }
}

/// A decorating [`StorageEngine`] that derives a durable change feed from source
/// commits without the source transaction manager knowing a projection exists.
///
/// Every [`commit`](StorageEngine::commit) is inspected: each record-version key
/// in the batch contributes a feed entry (deduplicated per record, keeping the
/// newest version's timestamp) that is appended to the **same** batch before it is
/// handed to the wrapped engine.
pub struct ChangeTrackingStore<S> {
    inner: S,
}

impl<S> ChangeTrackingStore<S> {
    /// Wrap `inner`.
    pub fn new(inner: S) -> Self {
        ChangeTrackingStore { inner }
    }

    /// Borrow the wrapped engine.
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// Consume the wrapper, returning the wrapped engine.
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: StorageEngine> ChangeTrackingStore<S> {
    /// Append one change entry per distinct source record in `batch`.
    fn decorate(&self, batch: &mut WriteBatch) {
        // (table_id, record_id) -> (max commit_ts, tombstone). A single commit can
        // only write one version per record, but deduplicating keeps the feed
        // minimal and order-stable even if a caller batches coalesced writes.
        let mut seen: Vec<(u64, RecordId, u64, bool)> = Vec::new();
        for (key, value) in batch.iter_ops() {
            let Some((table_id, id, ts)) = parse_record_version_key(key) else {
                continue;
            };
            // Tombstone status is best-effort metadata: the worker re-reads source
            // state anyway, so a decode failure must not fail the source commit.
            let tombstone = value
                .and_then(|v| Record::decode(v).ok())
                .map(|r| r.is_tombstone())
                .unwrap_or(false);
            match seen
                .iter_mut()
                .find(|(t, r, _, _)| *t == table_id && *r == id)
            {
                Some(slot) => {
                    if ts > slot.2 {
                        slot.2 = ts;
                        slot.3 = tombstone;
                    }
                }
                None => seen.push((table_id, id, ts, tombstone)),
            }
        }
        for (table_id, id, ts, tombstone) in seen {
            batch.put(
                storage::change_key(ts, table_id, &id),
                vec![u8::from(tombstone)],
            );
        }
    }
}

impl<S: StorageEngine> StorageEngine for ChangeTrackingStore<S> {
    fn get(&self, key: &[u8]) -> redunt_storage::Result<Option<Vec<u8>>> {
        self.inner.get(key)
    }

    fn scan(&self, range: &RangeSpec) -> redunt_storage::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.inner.scan(range)
    }

    fn commit(&self, mut batch: WriteBatch) -> redunt_storage::Result<u64> {
        self.decorate(&mut batch);
        self.inner.commit(batch)
    }

    fn snapshot(&self) -> redunt_storage::Result<Box<dyn ReadView>> {
        self.inner.snapshot()
    }

    fn stats(&self) -> redunt_storage::Result<redunt_storage::Stats> {
        self.inner.stats()
    }

    fn flush(&self) -> redunt_storage::Result<()> {
        self.inner.flush()
    }

    fn backend(&self) -> &'static str {
        self.inner.backend()
    }
}

/// A bounded batch of feed entries plus the cursor to resume strictly after.
#[derive(Clone, Debug, Default)]
pub struct ChangeBatch {
    /// The events in commit order.
    pub events: Vec<ChangeEvent>,
    /// The raw feed key of the last event; pass to [`ChangeFeedReader::scan_after`]
    /// to resume. `None` when the batch is empty.
    pub last_key: Option<Vec<u8>>,
    /// Whether the feed was exhausted by this batch.
    pub exhausted: bool,
}

/// A forward scan over the durable committed-change feed.
pub struct ChangeFeedReader<'a, S: StorageEngine> {
    engine: &'a S,
}

impl<'a, S: StorageEngine> ChangeFeedReader<'a, S> {
    /// Wrap the shared substrate.
    pub fn new(engine: &'a S) -> Self {
        ChangeFeedReader { engine }
    }

    /// Scan up to `limit` events with `commit_ts >= from` (`from = 0` → the whole
    /// feed). Used to start a freshly built projection at its snapshot boundary.
    pub fn scan_from_ts(&self, from: u64, limit: usize) -> Result<ChangeBatch> {
        self.scan_from_key(storage::change_scan_start(from), limit)
    }

    /// Resume strictly after `last_key` (an opaque key from a prior batch).
    pub fn scan_after(&self, last_key: &[u8], limit: usize) -> Result<ChangeBatch> {
        let mut start = last_key.to_vec();
        // Appending a 0x00 byte yields the smallest key strictly greater than
        // `last_key` for equal-length feed keys (see the module note).
        start.push(0x00);
        self.scan_from_key(start, limit)
    }

    fn scan_from_key(&self, start: Vec<u8>, limit: usize) -> Result<ChangeBatch> {
        if limit == 0 {
            return Ok(ChangeBatch {
                events: Vec::new(),
                last_key: None,
                exhausted: true,
            });
        }
        let prefix = storage::change_prefix();
        let end = redunt_storage::keyspace::prefix_upper_bound(&prefix);
        let spec = match end {
            Some(end) => RangeSpec::bounded(start, end, limit),
            None => RangeSpec::from(start, limit),
        };
        let entries = self.engine.scan(&spec)?;
        let exhausted = entries.len() < limit;
        let mut events = Vec::with_capacity(entries.len());
        let mut last_key = None;
        for (key, value) in entries {
            let Some((commit_ts, table_id, record_id)) = storage::parse_change_key(&key) else {
                continue;
            };
            events.push(ChangeEvent {
                commit_ts,
                table_id,
                record_id,
                tombstone: value.first().copied().unwrap_or(0) != 0,
            });
            last_key = Some(key);
        }
        Ok(ChangeBatch {
            events,
            last_key,
            exhausted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::schema::ColumnId;
    use redunt_core::Value;
    use redunt_storage::keyspace::record_version_key;
    use redunt_storage::MemoryStore;

    #[test]
    fn commit_writes_a_feed_entry_atomically() {
        let tracked = ChangeTrackingStore::new(MemoryStore::new());
        let id = RecordId::new_v7();
        let record = Record::new(id, 5, 1, vec![(ColumnId(2), Value::Int(7))]).unwrap();
        let bytes = record.encode(1024).unwrap();
        let ts = 1234;
        let mut batch = WriteBatch::new();
        batch.put(record_version_key(5, &id, ts), bytes);
        tracked.commit(batch).unwrap();

        // The source version and the feed entry are both present.
        assert!(tracked
            .get(&record_version_key(5, &id, ts))
            .unwrap()
            .is_some());
        let reader = ChangeFeedReader::new(&tracked);
        let batch = reader.scan_from_ts(0, 100).unwrap();
        assert_eq!(batch.events.len(), 1);
        assert_eq!(
            batch.events[0],
            ChangeEvent {
                commit_ts: ts,
                table_id: 5,
                record_id: id,
                tombstone: false
            }
        );
    }

    #[test]
    fn non_record_keys_produce_no_feed_entry() {
        let tracked = ChangeTrackingStore::new(MemoryStore::new());
        let mut batch = WriteBatch::new();
        batch.put(b"random".to_vec(), b"value".to_vec());
        tracked.commit(batch).unwrap();
        let reader = ChangeFeedReader::new(&tracked);
        assert!(reader.scan_from_ts(0, 100).unwrap().events.is_empty());
    }

    #[test]
    fn feed_scans_in_commit_order_and_resumes() {
        let tracked = ChangeTrackingStore::new(MemoryStore::new());
        let mut ids = Vec::new();
        for ts in [10u64, 30, 20, 40] {
            let id = RecordId::new_v7();
            ids.push((ts, id));
            let record = Record::new(id, 1, 1, vec![(ColumnId(2), Value::Int(ts as i64))]).unwrap();
            let mut batch = WriteBatch::new();
            batch.put(record_version_key(1, &id, ts), record.encode(1024).unwrap());
            tracked.commit(batch).unwrap();
        }
        let reader = ChangeFeedReader::new(&tracked);
        // Full scan is ordered by commit_ts.
        let all = reader.scan_from_ts(0, 100).unwrap();
        let ts: Vec<u64> = all.events.iter().map(|e| e.commit_ts).collect();
        assert_eq!(ts, vec![10, 20, 30, 40]);

        // Resuming after the second event skips it.
        let first_two = reader.scan_from_ts(0, 2).unwrap();
        assert_eq!(first_two.events.len(), 2);
        let rest = reader
            .scan_after(first_two.last_key.as_ref().unwrap(), 100)
            .unwrap();
        let ts: Vec<u64> = rest.events.iter().map(|e| e.commit_ts).collect();
        assert_eq!(ts, vec![30, 40]);

        // Starting from a timestamp is inclusive.
        let from_30 = reader.scan_from_ts(30, 100).unwrap();
        let ts: Vec<u64> = from_30.events.iter().map(|e| e.commit_ts).collect();
        assert_eq!(ts, vec![30, 40]);
    }
}
