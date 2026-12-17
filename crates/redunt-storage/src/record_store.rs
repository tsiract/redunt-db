//! The MVCC record store: maps logical [`Record`]s onto a [`StorageEngine`].
//!
//! Records are stored as version chains keyed by `(table_id, record_id,
//! commit_ts)` (`storage-engine.md` §5.3). A forward prefix scan therefore yields
//! the newest version first. Reads decode the newest version; snapshot reads take
//! the first version with `commit_ts <= snapshot`.
//!
//! ## Prototype scope
//!
//! Single-writer, no garbage collection: superseded versions accumulate. GC on the
//! oldest-active-snapshot horizon is deferred to the transactions milestone
//! (Experiment 3) and is called out in the experiment's limitations.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use redunt_core::record::{Record, FLAG_TOMBSTONE};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};

use crate::engine::{RangeSpec, StorageEngine, WriteBatch};
use crate::error::{Error, Result};
use crate::keyspace::{prefix_upper_bound, record_prefix, record_version_key};

/// Default inline record size ceiling (bytes, excluding CRC). Records larger than
/// this are rejected rather than spilled — out-of-line overflow is not implemented
/// in this prototype (`record-format.md` §8).
pub const DEFAULT_MAX_RECORD_BYTES: usize = 64 * 1024;

/// A logical table of MVCC records over a [`StorageEngine`].
pub struct RecordStore<S: StorageEngine> {
    engine: S,
    table_id: u64,
    schema_version: u32,
    clock: AtomicU64,
    max_record_bytes: usize,
}

/// Wall-clock microseconds since the Unix epoch (0 if the clock is before it).
fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

impl<S: StorageEngine> RecordStore<S> {
    /// Wrap an engine as the store for `table_id` at schema version 1.
    pub fn new(engine: S, table_id: u64) -> Self {
        RecordStore {
            engine,
            table_id,
            schema_version: 1,
            clock: AtomicU64::new(0),
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
        }
    }

    /// Override the per-record schema version recorded on writes.
    pub fn with_schema_version(mut self, schema_version: u32) -> Self {
        self.schema_version = schema_version;
        self
    }

    /// Override the inline record size ceiling.
    pub fn with_max_record_bytes(mut self, max: usize) -> Self {
        self.max_record_bytes = max;
        self
    }

    /// Borrow the underlying engine.
    pub fn engine(&self) -> &S {
        &self.engine
    }

    /// The table id this store writes to.
    pub fn table_id(&self) -> u64 {
        self.table_id
    }

    /// A strictly increasing hybrid-logical-clock timestamp in microseconds.
    fn next_ts(&self) -> u64 {
        let now = now_micros();
        loop {
            let last = self.clock.load(Ordering::SeqCst);
            let next = if now > last { now } else { last + 1 };
            if self
                .clock
                .compare_exchange_weak(last, next, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return next;
            }
        }
    }

    /// Build and encode a new version of `id`.
    fn encode_version(
        &self,
        id: RecordId,
        record_version: u64,
        commit_ts: u64,
        flags: u32,
        fields: Vec<(ColumnId, Value)>,
    ) -> Result<Vec<u8>> {
        let mut record = Record::new(id, self.table_id, self.schema_version, fields)?;
        record.record_version = record_version;
        record.commit_timestamp = commit_ts;
        record.flags = flags;
        Ok(record.encode(self.max_record_bytes)?)
    }

    /// Insert one record; returns its newly generated UUIDv7 id.
    pub fn insert(&self, fields: Vec<(ColumnId, Value)>) -> Result<RecordId> {
        let mut ids = self.insert_batch(vec![fields])?;
        // insert_batch always yields one id for one input; unwrap is safe but avoid it.
        ids.pop()
            .ok_or_else(|| Error::InvalidKey("insert_batch returned no id".into()))
    }

    /// Atomically insert a batch of records in a single commit.
    pub fn insert_batch(&self, batch: Vec<Vec<(ColumnId, Value)>>) -> Result<Vec<RecordId>> {
        let ts = self.next_ts();
        let mut wb = WriteBatch::new();
        let mut ids = Vec::with_capacity(batch.len());
        for fields in batch {
            let id = RecordId::new_v7();
            let bytes = self.encode_version(id, 1, ts, 0, fields)?;
            wb.put(record_version_key(self.table_id, &id, ts), bytes);
            ids.push(id);
        }
        self.engine.commit(wb)?;
        Ok(ids)
    }

    /// Update a record: appends a new version with an incremented `record_version`.
    ///
    /// Returns the new `record_version`. Fails if the record does not exist.
    pub fn update(&self, id: RecordId, fields: Vec<(ColumnId, Value)>) -> Result<u64> {
        let current = self
            .get(id)?
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        if current.is_tombstone() {
            return Err(Error::NotFound(id.to_string()));
        }
        let new_version = current.record_version + 1;
        let ts = self.next_ts();
        let bytes = self.encode_version(id, new_version, ts, 0, fields)?;
        let mut wb = WriteBatch::new();
        wb.put(record_version_key(self.table_id, &id, ts), bytes);
        self.engine.commit(wb)?;
        Ok(new_version)
    }

    /// Logically delete a record by appending a tombstone version.
    pub fn delete(&self, id: RecordId) -> Result<()> {
        let current = self
            .get(id)?
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let new_version = current.record_version + 1;
        let ts = self.next_ts();
        let bytes = self.encode_version(id, new_version, ts, FLAG_TOMBSTONE, Vec::new())?;
        let mut wb = WriteBatch::new();
        wb.put(record_version_key(self.table_id, &id, ts), bytes);
        self.engine.commit(wb)?;
        Ok(())
    }

    /// The raw version chain for `id`, newest first, up to `limit` entries.
    fn version_chain(&self, id: RecordId, limit: usize) -> Result<Vec<Record>> {
        let prefix = record_prefix(self.table_id, &id);
        let end = prefix_upper_bound(&prefix);
        let spec = match end {
            Some(end) => RangeSpec::bounded(prefix, end, limit),
            None => RangeSpec::from(prefix, limit),
        };
        let entries = self.engine.scan(&spec)?;
        let mut out = Vec::with_capacity(entries.len());
        for (_, value) in entries {
            out.push(Record::decode(&value)?);
        }
        Ok(out)
    }

    /// Read the newest non-tombstone version of `id` (the latest read path).
    pub fn get(&self, id: RecordId) -> Result<Option<Record>> {
        let chain = self.version_chain(id, 1)?;
        match chain.into_iter().next() {
            Some(record) if !record.is_tombstone() => Ok(Some(record)),
            _ => Ok(None),
        }
    }

    /// Read `id` as of `snapshot_ts`: the first version with `commit_ts <= snapshot_ts`.
    pub fn get_at(&self, id: RecordId, snapshot_ts: u64) -> Result<Option<Record>> {
        // Walk the chain (newest-first) until a version is visible to the snapshot.
        let chain = self.version_chain(id, 1024)?;
        for record in chain {
            if record.commit_timestamp <= snapshot_ts {
                return Ok((!record.is_tombstone()).then_some(record));
            }
        }
        Ok(None)
    }

    /// Number of retained versions for `id` (proxy for MVCC chain growth).
    pub fn version_count(&self, id: RecordId) -> Result<usize> {
        Ok(self.version_chain(id, usize::MAX)?.len())
    }

    /// Best-effort store statistics from the engine.
    pub fn stats(&self) -> Result<crate::engine::Stats> {
        self.engine.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;

    fn store() -> RecordStore<MemoryStore> {
        RecordStore::new(MemoryStore::new(), 1)
    }

    fn sample(age: i64) -> Vec<(ColumnId, Value)> {
        vec![
            (ColumnId(2), Value::String("Ada".into())),
            (ColumnId(3), Value::Int(age)),
        ]
    }

    #[test]
    fn insert_get_roundtrip() {
        let s = store();
        let id = s.insert(sample(36)).unwrap();
        let got = s.get(id).unwrap().unwrap();
        assert_eq!(got.table_id, 1);
        assert_eq!(got.record_version, 1);
        assert_eq!(got.fields.len(), 2);
        assert_eq!(got.field(ColumnId(3)), Some(&Value::Int(36)));
    }

    #[test]
    fn update_advances_record_version_and_keeps_history() {
        let s = store();
        let id = s.insert(sample(36)).unwrap();
        let v2 = s.update(id, sample(37)).unwrap();
        assert_eq!(v2, 2);
        let got = s.get(id).unwrap().unwrap();
        assert_eq!(got.field(ColumnId(3)), Some(&Value::Int(37)));
        assert_eq!(got.record_version, 2);
        assert_eq!(s.version_count(id).unwrap(), 2);
    }

    #[test]
    fn delete_hides_record_but_retains_tombstone_version() {
        let s = store();
        let id = s.insert(sample(36)).unwrap();
        s.delete(id).unwrap();
        assert!(s.get(id).unwrap().is_none());
        assert_eq!(s.version_count(id).unwrap(), 2);
    }

    #[test]
    fn snapshot_read_sees_old_version() {
        let s = store();
        let id = s.insert(sample(1)).unwrap();
        let first = s.get(id).unwrap().unwrap().commit_timestamp;
        s.update(id, sample(2)).unwrap();
        // As of the first version's commit_ts, we must still see age = 1.
        let old = s.get_at(id, first).unwrap().unwrap();
        assert_eq!(old.field(ColumnId(3)), Some(&Value::Int(1)));
    }

    #[test]
    fn batch_insert_returns_all_ids() {
        let s = store();
        let ids = s
            .insert_batch(vec![sample(10), sample(20), sample(30)])
            .unwrap();
        assert_eq!(ids.len(), 3);
        for id in ids {
            assert!(s.get(id).unwrap().is_some());
        }
    }

    #[test]
    fn update_missing_record_is_not_found() {
        let s = store();
        let missing = RecordId::new_v7();
        assert!(matches!(
            s.update(missing, sample(1)),
            Err(Error::NotFound(_))
        ));
    }
}
