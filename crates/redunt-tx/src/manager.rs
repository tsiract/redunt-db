//! The single-node transaction manager: MVCC visibility, WAL durability, and
//! optimistic concurrency control, over a [`StorageEngine`].
//!
//! See the crate-level docs for the full transaction contract. In short: each
//! committed transaction is a set of version writes to a key range scan of MVCC
//! chains (ADR-009), persisted through the [`Wal`] before it is applied to the
//! substrate and published as visible.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use redunt_core::codec::write_uvarint;
use redunt_core::record::Record;
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_index::IndexKind;
use redunt_storage::engine::{RangeSpec, StorageEngine, WriteBatch};
use redunt_storage::keyspace::{
    parse_record_version_key, prefix_upper_bound, record_prefix, record_version_key, KS_RECORD,
};
use redunt_storage::record_store::DEFAULT_MAX_RECORD_BYTES;

use crate::error::{Result, TxError};
use crate::fault::{self, FaultPoint};
use crate::index::{self, IndexConfig, WriteOp};
use crate::tx::{CommitOutcome, Transaction};
use crate::wal::{ReplayOutcome, Wal, WalRecord};

/// What recovery did when the manager was opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Transactions whose `Commit` marker was durable and were re-applied.
    pub committed_txs: u64,
    /// Transactions that were begun but never committed (or were aborted) and
    /// whose writes were discarded.
    pub discarded_txs: u64,
    /// Record versions re-applied to the storage engine during replay.
    pub replayed_records: u64,
    /// Bytes discarded from the log tail as a torn/incomplete frame.
    pub truncated_bytes: u64,
    /// Bytes of WAL replayed from the last checkpoint (`recovery.md` §8
    /// `recovery.wal_bytes_replayed`).
    pub wal_bytes_replayed: u64,
    /// Redo frames applied at or after the last checkpoint (`recovery.md` §8
    /// `recovery.frames_replayed`).
    pub frames_replayed: u64,
    /// Log offset redo replay started from — the last checkpoint's LSN
    /// (`recovery.md` §8 `recovery.checkpoint_lsn`).
    pub checkpoint_lsn: u64,
    /// The WAL format version read from the header.
    pub wal_format_version: u16,
    /// The highest commit timestamp seen during replay (the new visible horizon).
    pub max_commit_ts: u64,
    /// The highest transaction id seen during replay.
    pub max_tx_id: u64,
}

/// Wall-clock microseconds since the Unix epoch (0 if the clock predates it).
fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// A live record's identity and its current field tuples, for index backfill.
type LiveRecord = (RecordId, Vec<(ColumnId, Value)>);

/// A single-node transactional store over one table of MVCC records.
///
/// The manager owns the storage engine and the write-ahead log. It is `Send +
/// Sync` whenever the engine is, so it can be shared across threads.
pub struct TransactionManager<S: StorageEngine> {
    engine: S,
    wal: Mutex<Wal>,
    pub(crate) table_id: u64,
    pub(crate) schema_version: u32,
    pub(crate) max_record_bytes: usize,
    /// Highest commit timestamp published as visible. Snapshots read `<=` it.
    visible_ts: AtomicU64,
    /// Monotonic transaction-id allocator (advanced past any replayed id).
    next_tx_id: AtomicU64,
    /// Serialises the commit critical section (validate → log → apply → publish).
    commit_lock: Mutex<()>,
    /// The indexes declared on this table, maintained at commit time. Reloaded
    /// from the durable catalog on open; see [`crate::index`].
    indexes: Mutex<BTreeMap<u64, IndexConfig>>,
}

impl<S: StorageEngine> TransactionManager<S> {
    /// Open (or create) the transaction manager, replaying the WAL at `wal_path`.
    ///
    /// Recovery re-applies every committed transaction and discards incomplete
    /// ones; see [`RecoveryReport`]. The returned manager is ready for new
    /// transactions with the replayed commit horizon already visible.
    pub fn open(
        engine: S,
        wal_path: impl AsRef<Path>,
        table_id: u64,
    ) -> Result<(Self, RecoveryReport)> {
        let (wal, outcome) = Wal::open(wal_path)?;
        let report = recover(&engine, &outcome)?;
        let indexes = index::load(&engine, table_id)?;
        let manager = TransactionManager {
            engine,
            wal: Mutex::new(wal),
            table_id,
            schema_version: 1,
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
            visible_ts: AtomicU64::new(report.max_commit_ts),
            next_tx_id: AtomicU64::new(report.max_tx_id.saturating_add(1)),
            commit_lock: Mutex::new(()),
            indexes: Mutex::new(indexes),
        };
        Ok((manager, report))
    }

    /// Override the schema version recorded on written versions.
    pub fn with_schema_version(mut self, schema_version: u32) -> Self {
        self.schema_version = schema_version;
        self
    }

    /// Override the inline record size ceiling.
    pub fn with_max_record_bytes(mut self, max: usize) -> Self {
        self.max_record_bytes = max;
        self
    }

    /// The logical table this manager stores records for.
    pub fn table_id(&self) -> u64 {
        self.table_id
    }

    /// The secondary indexes declared on this table, ascending by index id.
    ///
    /// This is the registry the commit-time maintenance hook consults and the
    /// query planner plans against; it is reloaded from the durable catalog when
    /// the manager is opened.
    pub fn indexes(&self) -> Vec<IndexConfig> {
        self.indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Declare a secondary index over `columns` (leading component first),
    /// persist its definition, and **backfill** every row already visible.
    ///
    /// The definition and the backfilled entries are applied in one atomic batch,
    /// so an index is complete from the moment it exists: a query planned against
    /// it can never miss a pre-existing record. Re-declaring an identical
    /// definition is idempotent (the entries are rewritten to the same keys).
    pub fn create_index(
        &self,
        index_id: u64,
        kind: IndexKind,
        columns: Vec<ColumnId>,
    ) -> Result<()> {
        if columns.is_empty() {
            return Err(TxError::Catalog(format!(
                "index {index_id} names no columns"
            )));
        }
        let cfg = IndexConfig {
            index_id,
            kind,
            columns,
        };
        let snapshot_ts = self.visible_ts();
        let mut ops = vec![index::definition_put(self.table_id, &cfg)];
        for (id, fields) in self.live_records(snapshot_ts)? {
            index::maintain(
                std::slice::from_ref(&cfg),
                &id,
                None,
                Some(&fields),
                &mut ops,
            )?;
        }
        apply_ops(&self.engine, ops)?;
        self.indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(index_id, cfg);
        Ok(())
    }

    /// Every record visible at `snapshot_ts` for this table, as `(id, fields)`,
    /// in ascending record-id order — the rows a newly created index backfills.
    fn live_records(&self, snapshot_ts: u64) -> Result<Vec<LiveRecord>> {
        let mut prefix = Vec::with_capacity(1 + 5);
        prefix.push(KS_RECORD);
        write_uvarint(&mut prefix, self.table_id);
        let end = prefix_upper_bound(&prefix)
            .ok_or_else(|| TxError::Catalog("record prefix has no upper bound".into()))?;
        let entries = self
            .engine
            .scan(&RangeSpec::bounded(prefix, end, usize::MAX))?;
        let mut out = Vec::new();
        let mut taken: Option<RecordId> = None;
        for (key, value) in entries {
            let Some((_table, id, ts)) = parse_record_version_key(&key) else {
                continue;
            };
            // Version keys are newest-first, so the first version at or below the
            // snapshot is the visible one; older versions of the same id are
            // already settled and skipped.
            if taken == Some(id) {
                continue;
            }
            if ts > snapshot_ts {
                continue;
            }
            taken = Some(id);
            let record = Record::decode(&value)?;
            if !record.is_tombstone() {
                out.push((id, record.fields));
            }
        }
        Ok(out)
    }

    /// Remove index `index_id`: its catalog definition **and** every entry it
    /// owns, in one atomic batch. Returns whether an index was actually present.
    pub fn drop_index(&self, index_id: u64) -> Result<bool> {
        let removed = self
            .indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&index_id)
            .is_some();
        if !removed {
            return Ok(false);
        }
        let mut ops = vec![index::definition_delete(self.table_id, index_id)];
        for (key, _value) in self.engine.scan(&index::entries_range(index_id))? {
            ops.push(WriteOp::Delete(key));
        }
        apply_ops(&self.engine, ops)?;
        Ok(true)
    }

    /// The highest commit timestamp visible to new transactions.
    pub fn visible_ts(&self) -> u64 {
        self.visible_ts.load(Ordering::SeqCst)
    }

    /// The human-readable backend name of the underlying engine.
    pub fn backend(&self) -> &'static str {
        self.engine.backend()
    }

    /// Begin a new transaction at the current visible snapshot.
    pub fn begin(&self) -> Transaction<'_, S> {
        let snapshot_ts = self.visible_ts();
        let tx_id = self.next_tx_id.fetch_add(1, Ordering::SeqCst);
        Transaction::new(self, tx_id, snapshot_ts)
    }

    /// Read the newest version of `id` visible to the latest snapshot.
    pub fn read(&self, id: RecordId) -> Result<Option<Record>> {
        self.read_at(id, self.visible_ts())
    }

    /// Read `id` as of `snapshot_ts`: the newest version with
    /// `commit_timestamp <= snapshot_ts`, or `None` if that version is a tombstone.
    pub fn read_at(&self, id: RecordId, snapshot_ts: u64) -> Result<Option<Record>> {
        Ok(self
            .read_version_at(id, snapshot_ts)?
            .filter(|record| !record.is_tombstone()))
    }

    /// Number of retained versions for `id` (MVCC chain length).
    pub fn version_count(&self, id: RecordId) -> Result<usize> {
        let prefix = record_prefix(self.table_id, &id);
        let end = match prefix_upper_bound(&prefix) {
            Some(end) => end,
            None => return Ok(0),
        };
        Ok(self
            .engine
            .scan(&RangeSpec::bounded(prefix, end, usize::MAX))?
            .len())
    }

    /// Compact the WAL to a checkpoint at the current visible timestamp.
    ///
    /// Crash-safe: the log is atomically replaced with a fresh header plus a
    /// `Checkpoint { base_ts }` frame (see [`Wal::rotate`]).
    pub fn checkpoint(&self) -> Result<()> {
        fault::fire(FaultPoint::DuringCheckpoint);
        let base_ts = self.visible_ts();
        let mut wal = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        wal.rotate(base_ts)?;
        Ok(())
    }

    /// The commit critical section: validate (OCC), assign a commit timestamp,
    /// persist through the WAL, apply to the engine, and publish.
    pub(crate) fn commit_tx(&self, tx: Transaction<'_, S>) -> Result<CommitOutcome> {
        // One commit runs at a time; reads never take this lock.
        let _guard = self.commit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot_ts = tx.snapshot_ts();

        // 1. First-committer-wins validation: reject if any written key gained a
        //    version after this transaction's snapshot.
        for id in tx.write_ids() {
            let latest_ts = self.latest_commit_ts(*id)?;
            if latest_ts > snapshot_ts {
                return Err(TxError::Conflict {
                    table_id: self.table_id,
                    record_id: id.to_string(),
                    snapshot_ts,
                    latest_ts,
                });
            }
        }

        if tx.is_empty() {
            // A read-only transaction persists nothing and commits trivially.
            return Ok(CommitOutcome {
                commit_ts: self.visible_ts(),
                records_written: 0,
            });
        }

        // 2. Assign the commit timestamp and materialise the record versions,
        //    along with the per-record field view index maintenance needs.
        let commit_ts = self.next_commit_ts();
        let tx_id = tx.tx_id();
        let (record_kvs, written) = tx.into_kvs(commit_ts)?;
        let records_written = record_kvs.len();

        // 3. Assemble the full write set: the record versions, then the index
        //    maintenance for every declared index (ADR-004 IDX-4). Building both
        //    into one op list is what makes the record version and its index
        //    entries reach the log and the substrate together.
        let mut ops: Vec<WriteOp> = Vec::with_capacity(record_kvs.len() * 2);
        for (key, value) in record_kvs {
            ops.push(WriteOp::Put(key, value));
        }
        let index_configs = self.indexes();
        if !index_configs.is_empty() {
            for write in &written {
                // The version visible at the snapshot is the entry currently in
                // the index; OCC guarantees no later commit touched this record.
                let previous = self.read_at(write.id, snapshot_ts)?;
                index::maintain(
                    &index_configs,
                    &write.id,
                    previous.as_ref().map(|record| record.fields.as_slice()),
                    write.fields.as_deref(),
                    &mut ops,
                )?;
            }
        }

        // A crash here models one that lands while an index update is being
        // assembled but before anything is persisted: the record version and its
        // index entries are written together, so both must vanish.
        if !index_configs.is_empty() {
            fault::fire(FaultPoint::DuringIndexUpdate);
        }

        // 4. Persist the transaction and cross the durability barrier. The commit
        //    is durable once `sync` returns; everything after is completion.
        {
            let mut wal = self.wal.lock().unwrap_or_else(|e| e.into_inner());
            fault::fire(FaultPoint::BeforeWalWrite);
            let mut body = Vec::with_capacity(ops.len() + 1);
            body.push(WalRecord::Begin { tx_id });
            for op in &ops {
                match op {
                    WriteOp::Put(key, value) => body.push(WalRecord::Put {
                        tx_id,
                        key: key.clone(),
                        value: value.clone(),
                    }),
                    WriteOp::Delete(key) => body.push(WalRecord::Delete {
                        tx_id,
                        key: key.clone(),
                    }),
                }
            }
            wal.append_frames(&body)?;
            fault::fire(FaultPoint::AfterWalBeginBeforeCommit);
            wal.append_frames(&[WalRecord::Commit { tx_id, commit_ts }])?;
            wal.sync()?;
        }
        fault::fire(FaultPoint::AfterWalSyncBeforeApply);

        // 5. Apply atomically to the storage engine.
        apply_ops(&self.engine, ops)?;
        fault::fire(FaultPoint::AfterApply);

        // 6. Publish: the transaction becomes visible to new snapshots.
        self.visible_ts.store(commit_ts, Ordering::SeqCst);
        Ok(CommitOutcome {
            commit_ts,
            records_written,
        })
    }

    /// A strictly increasing commit timestamp, called under `commit_lock`.
    fn next_commit_ts(&self) -> u64 {
        let now = now_micros();
        let last = self.visible_ts.load(Ordering::SeqCst);
        if now > last {
            now
        } else {
            last + 1
        }
    }

    /// The newest version of `id` at or before `snapshot_ts` (tombstones included).
    ///
    /// Because version keys are the inverted big-endian timestamp (ADR-009), the
    /// visible version is simply the first key in `[key(snapshot_ts), prefix_end)`,
    /// so this is one bounded index range lookup rather than a chain walk.
    fn read_version_at(&self, id: RecordId, snapshot_ts: u64) -> Result<Option<Record>> {
        let prefix = record_prefix(self.table_id, &id);
        let end = match prefix_upper_bound(&prefix) {
            Some(end) => end,
            None => return Ok(None),
        };
        let start = record_version_key(self.table_id, &id, snapshot_ts);
        let entries = self.engine.scan(&RangeSpec::bounded(start, end, 1))?;
        match entries.into_iter().next() {
            Some((_, value)) => Ok(Some(Record::decode(&value)?)),
            None => Ok(None),
        }
    }

    /// The `record_version` of the newest version visible at `snapshot_ts`, or 0.
    pub(crate) fn base_version_at(&self, id: RecordId, snapshot_ts: u64) -> Result<u64> {
        Ok(self
            .read_version_at(id, snapshot_ts)?
            .map_or(0, |record| record.record_version))
    }

    /// The commit timestamp of the newest committed version of `id` (0 if none).
    fn latest_commit_ts(&self, id: RecordId) -> Result<u64> {
        let prefix = record_prefix(self.table_id, &id);
        let end = match prefix_upper_bound(&prefix) {
            Some(end) => end,
            None => return Ok(0),
        };
        let entries = self.engine.scan(&RangeSpec::bounded(prefix, end, 1))?;
        match entries.into_iter().next() {
            Some((_, value)) => Ok(Record::decode(&value)?.commit_timestamp),
            None => Ok(0),
        }
    }
}

/// Apply a commit's physical ops to `engine` as one atomic [`WriteBatch`].
///
/// Used both for a transaction's commit (record versions + index maintenance)
/// and for a committed index definition; the ops are applied in order, so a
/// delete followed by a put of the same key leaves the put.
fn apply_ops<S: StorageEngine>(engine: &S, ops: Vec<WriteOp>) -> Result<()> {
    let mut batch = WriteBatch::new();
    for op in ops {
        match op {
            WriteOp::Put(key, value) => batch.put(key, value),
            WriteOp::Delete(key) => batch.delete(key),
        }
    }
    engine.commit(batch)?;
    Ok(())
}

/// Replay a scanned log into `engine`, returning what was applied and discarded.
///
/// A transaction's writes are applied iff its `Commit` frame follows them; the
/// application is a single atomic [`WriteBatch`] per transaction. Replay is
/// idempotent (version keys embed their commit timestamp), so it is safe to run
/// repeatedly.
fn recover<S: StorageEngine>(engine: &S, outcome: &ReplayOutcome) -> Result<RecoveryReport> {
    let mut report = RecoveryReport {
        truncated_bytes: outcome.truncated_bytes,
        wal_bytes_replayed: outcome.wal_bytes_replayed(),
        frames_replayed: outcome.frames_replayed,
        checkpoint_lsn: outcome.checkpoint_lsn,
        wal_format_version: outcome.format_version,
        ..RecoveryReport::default()
    };

    // The transaction currently being assembled, if any.
    let mut pending: Option<WriteBatch> = None;

    for record in &outcome.records {
        match record {
            WalRecord::Begin { tx_id } => {
                if pending.take().is_some() {
                    report.discarded_txs += 1;
                }
                report.max_tx_id = report.max_tx_id.max(*tx_id);
                pending = Some(WriteBatch::new());
            }
            WalRecord::Put { key, value, .. } => {
                if let Some(batch) = pending.as_mut() {
                    batch.put(key.clone(), value.clone());
                }
            }
            WalRecord::Delete { key, .. } => {
                if let Some(batch) = pending.as_mut() {
                    batch.delete(key.clone());
                }
            }
            WalRecord::Commit { commit_ts, .. } => {
                if let Some(batch) = pending.take() {
                    let applied = batch.len() as u64;
                    if applied > 0 {
                        engine.commit(batch)?;
                    }
                    report.committed_txs += 1;
                    report.replayed_records += applied;
                    report.max_commit_ts = report.max_commit_ts.max(*commit_ts);
                }
                fault::fire(FaultPoint::DuringReplay);
            }
            WalRecord::Abort { .. } => {
                if pending.take().is_some() {
                    report.discarded_txs += 1;
                }
            }
            WalRecord::Checkpoint { base_ts } => {
                report.max_commit_ts = report.max_commit_ts.max(*base_ts);
            }
        }
    }

    // A trailing transaction with no commit marker was never durable.
    if pending.take().is_some() {
        report.discarded_txs += 1;
    }

    Ok(report)
}
