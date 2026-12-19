//! The transaction object and its buffered write set.
//!
//! A [`Transaction`] borrows its [`TransactionManager`] for reads (snapshot
//! visibility) and accumulates mutations in an ordered write set. It is consumed
//! by [`Transaction::commit`] or [`Transaction::rollback`], so it cannot be used
//! after completion.

use std::collections::BTreeMap;

use redunt_core::record::{Record, FLAG_TOMBSTONE};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_storage::keyspace::record_version_key;
use redunt_storage::StorageEngine;

use crate::error::{Result, TxError};
use crate::manager::TransactionManager;

/// A buffered mutation for one record id, applied at commit.
#[derive(Clone, Debug)]
enum PendingWrite {
    /// A live version (an insert or an update).
    Put {
        /// MVCC lineage counter for the version written at commit.
        record_version: u64,
        /// Typed fields of the new version.
        fields: Vec<(ColumnId, Value)>,
    },
    /// A tombstone version (a logical delete).
    Delete {
        /// MVCC lineage counter for the tombstone version.
        record_version: u64,
    },
}

/// The outcome of a successful [`Transaction::commit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitOutcome {
    /// The commit timestamp assigned to this transaction's versions.
    pub commit_ts: u64,
    /// Number of record versions written (0 for a read-only transaction).
    pub records_written: usize,
}

/// The encoded `(version_key, value)` pairs a commit persists to the substrate.
pub(crate) type EncodedKvs = Vec<(Vec<u8>, Vec<u8>)>;

/// The materialised form of one buffered write, for commit-time index
/// maintenance: the record's identity and the field values of the version being
/// written, or `None` when the write is a tombstone.
pub(crate) struct WrittenRecord {
    /// The record's identity.
    pub id: RecordId,
    /// The new version's field values, or `None` for a tombstone.
    pub fields: Option<Vec<(ColumnId, Value)>>,
}

/// A single-node transaction over one table of MVCC records.
///
/// Reads observe the manager's committed state as of `snapshot_ts` plus this
/// transaction's own buffered writes (read-your-writes). Writes stay in memory
/// until [`Transaction::commit`].
pub struct Transaction<'a, S: StorageEngine> {
    manager: &'a TransactionManager<S>,
    tx_id: u64,
    snapshot_ts: u64,
    writes: BTreeMap<RecordId, PendingWrite>,
}

impl<'a, S: StorageEngine> Transaction<'a, S> {
    /// Begin a transaction at `snapshot_ts`. Called by
    /// [`TransactionManager::begin`].
    pub(crate) fn new(manager: &'a TransactionManager<S>, tx_id: u64, snapshot_ts: u64) -> Self {
        Transaction {
            manager,
            tx_id,
            snapshot_ts,
            writes: BTreeMap::new(),
        }
    }

    /// The process-unique transaction identifier (also the WAL correlation id).
    pub fn tx_id(&self) -> u64 {
        self.tx_id
    }

    /// The snapshot timestamp this transaction reads at.
    pub fn snapshot_ts(&self) -> u64 {
        self.snapshot_ts
    }

    /// The number of buffered record writes so far.
    pub fn write_count(&self) -> usize {
        self.writes.len()
    }

    /// Whether the transaction has buffered no writes (a read-only transaction).
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    /// Read a record, observing this transaction's own buffered writes first and
    /// then the committed state as of the snapshot.
    ///
    /// A version this transaction has written but not committed is returned with
    /// `commit_timestamp == 0`, because no commit timestamp has been assigned yet.
    pub fn read(&self, id: RecordId) -> Result<Option<Record>> {
        if let Some(pending) = self.writes.get(&id) {
            return self.materialize(id, pending);
        }
        self.manager.read_at(id, self.snapshot_ts)
    }

    /// Insert a new record, generating a fresh UUIDv7 identity.
    pub fn insert(&mut self, fields: Vec<(ColumnId, Value)>) -> Result<RecordId> {
        let id = RecordId::new_v7();
        self.insert_with_id(id, fields)?;
        Ok(id)
    }

    /// Insert a new record under a caller-supplied identity.
    ///
    /// Fails with [`TxError::AlreadyExists`] if the id was already inserted in
    /// this transaction, or if a live version is visible at the snapshot.
    pub fn insert_with_id(&mut self, id: RecordId, fields: Vec<(ColumnId, Value)>) -> Result<()> {
        // Validate/normalise the fields eagerly so a bad column layout fails here,
        // not at commit time.
        Record::new(
            id,
            self.manager.table_id,
            self.manager.schema_version,
            fields.clone(),
        )?;
        if self.writes.contains_key(&id) {
            return self.already_exists(id);
        }
        if self.manager.read_at(id, self.snapshot_ts)?.is_some() {
            return self.already_exists(id);
        }
        // Continue the record's version lineage (a prior tombstone still counts),
        // so a re-insert after a delete advances `record_version` rather than
        // restarting it.
        let version = self.manager.base_version_at(id, self.snapshot_ts)? + 1;
        self.writes.insert(
            id,
            PendingWrite::Put {
                record_version: version,
                fields,
            },
        );
        Ok(())
    }

    /// Replace the fields of an existing record, appending a new version.
    ///
    /// Fails with [`TxError::NotFound`] if no live version is visible.
    pub fn update(&mut self, id: RecordId, fields: Vec<(ColumnId, Value)>) -> Result<()> {
        let current = self.live_or_not_found(id)?;
        Record::new(
            id,
            self.manager.table_id,
            self.manager.schema_version,
            fields.clone(),
        )?;
        let record_version = current.record_version + 1;
        self.writes.insert(
            id,
            PendingWrite::Put {
                record_version,
                fields,
            },
        );
        Ok(())
    }

    /// Logically delete a record by appending a tombstone version.
    ///
    /// Fails with [`TxError::NotFound`] if no live version is visible.
    pub fn delete(&mut self, id: RecordId) -> Result<()> {
        let current = self.live_or_not_found(id)?;
        let record_version = current.record_version + 1;
        self.writes
            .insert(id, PendingWrite::Delete { record_version });
        Ok(())
    }

    /// Commit the transaction, persisting its writes through the WAL and applying
    /// them to the storage engine. Consumes the transaction.
    pub fn commit(self) -> Result<CommitOutcome> {
        let manager = self.manager;
        manager.commit_tx(self)
    }

    /// Discard the transaction's buffered writes. Consumes the transaction and
    /// never fails; the write set is simply dropped, so no version becomes visible.
    pub fn rollback(self) {
        drop(self);
    }

    /// The ids this transaction has written, in ascending ([UUIDv7](redunt_core::RecordId)) order.
    pub(crate) fn write_ids(&self) -> impl Iterator<Item = &RecordId> {
        self.writes.keys()
    }

    /// Materialise the encoded `(version_key, value)` pairs to persist at commit,
    /// alongside the per-record field view the index-maintenance hook consumes.
    pub(crate) fn into_kvs(self, commit_ts: u64) -> Result<(EncodedKvs, Vec<WrittenRecord>)> {
        let mut kvs = Vec::with_capacity(self.writes.len());
        let mut written = Vec::with_capacity(self.writes.len());
        for (id, pending) in self.writes {
            let (record_version, flags, fields) = match pending {
                PendingWrite::Put {
                    record_version,
                    fields,
                } => (record_version, 0u32, fields),
                PendingWrite::Delete { record_version } => {
                    (record_version, FLAG_TOMBSTONE, Vec::new())
                }
            };
            let mut record = Record::new(
                id,
                self.manager.table_id,
                self.manager.schema_version,
                fields,
            )?;
            record.record_version = record_version;
            record.commit_timestamp = commit_ts;
            record.flags = flags;
            let value = record.encode(self.manager.max_record_bytes)?;
            let key = record_version_key(self.manager.table_id, &id, commit_ts);
            kvs.push((key, value));
            written.push(WrittenRecord {
                id,
                fields: (!record.is_tombstone()).then_some(record.fields),
            });
        }
        Ok((kvs, written))
    }

    /// The current live version of `id` (read-your-writes aware), or
    /// [`TxError::NotFound`] if none is visible.
    fn live_or_not_found(&self, id: RecordId) -> Result<Record> {
        match self.read(id)? {
            Some(record) => Ok(record),
            None => Err(TxError::NotFound {
                table_id: self.manager.table_id,
                record_id: id.to_string(),
            }),
        }
    }

    /// Render a buffered write as a [`Record`]; a pending delete yields `None`.
    fn materialize(&self, id: RecordId, pending: &PendingWrite) -> Result<Option<Record>> {
        match pending {
            PendingWrite::Put {
                record_version,
                fields,
            } => {
                let mut record = Record::new(
                    id,
                    self.manager.table_id,
                    self.manager.schema_version,
                    fields.clone(),
                )?;
                record.record_version = *record_version;
                // No commit timestamp has been assigned yet; see `read`.
                record.commit_timestamp = 0;
                Ok(Some(record))
            }
            PendingWrite::Delete { .. } => Ok(None),
        }
    }

    fn already_exists<T>(&self, id: RecordId) -> Result<T> {
        Err(TxError::AlreadyExists {
            table_id: self.manager.table_id,
            record_id: id.to_string(),
        })
    }
}
