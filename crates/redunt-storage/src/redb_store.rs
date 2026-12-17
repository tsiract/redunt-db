//! The redb-backed [`StorageEngine`] (ADR-001 Phase 1 substrate).
//!
//! redb is a pure-Rust, ACID, copy-on-write B-tree key-value store. It provides
//! ordered iteration and durable commits, which is exactly the minimal capability
//! set [`StorageEngine`] needs. Commits are durable by default (redb fsyncs on
//! `WriteTransaction::commit`), so [`RedbStore::flush`] is a no-op.
//!
//! The redb table types borrow their transaction, so every access opens the table
//! inside a helper rather than naming the borrowed table type at the boundary.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use redb::{Database, ReadTransaction, ReadableTableMetadata, TableDefinition};

use crate::engine::{RangeSpec, ReadView, Stats, StorageEngine, WriteBatch, WriteOp};
use crate::error::{Error, Result};

/// The single redb table holding every ReduntDB key space (prefix-namespaced).
const DATA: TableDefinition<&[u8], &[u8]> = TableDefinition::new("redunt");

/// Convert any redb error into a storage error without leaking the substrate type.
fn rdb<E: std::fmt::Display>(what: &'static str, e: E) -> Error {
    Error::Redb(format!("{what}: {e}"))
}

/// A durable, ordered key-value store backed by redb.
pub struct RedbStore {
    db: Database,
    seq: AtomicU64,
    path: PathBuf,
}

impl RedbStore {
    /// Create a new store at `path`, creating the backing table if needed.
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let db = Database::create(&path).map_err(|e| rdb("create", e))?;
        let store = RedbStore {
            db,
            seq: AtomicU64::new(0),
            path,
        };
        store.ensure_table()?;
        Ok(store)
    }

    /// Open an existing store, failing if it does not exist.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let db = Database::open(&path).map_err(|e| rdb("open", e))?;
        let store = RedbStore {
            db,
            seq: AtomicU64::new(0),
            path,
        };
        store.ensure_table()?;
        Ok(store)
    }

    /// Ensure the backing table exists by opening it once in a write txn.
    fn ensure_table(&self) -> Result<()> {
        let txn = self.db.begin_write().map_err(|e| rdb("begin_write", e))?;
        {
            let _table = txn.open_table(DATA).map_err(|e| rdb("open_table", e))?;
        }
        txn.commit().map_err(|e| rdb("commit", e))?;
        Ok(())
    }
}

/// Point read through a read transaction.
fn read_get(txn: &ReadTransaction, key: &[u8]) -> Result<Option<Vec<u8>>> {
    let table = txn.open_table(DATA).map_err(|e| rdb("open_table", e))?;
    Ok(table
        .get(key)
        .map_err(|e| rdb("get", e))?
        .map(|v| v.value().to_vec()))
}

/// Bounded ordered scan through a read transaction.
fn read_scan(txn: &ReadTransaction, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let table = txn.open_table(DATA).map_err(|e| rdb("open_table", e))?;
    let start: &[u8] = &range.start;
    let iter = match &range.end {
        Some(end) => table.range::<&[u8]>(start..end.as_slice()),
        None => table.range::<&[u8]>(start..),
    }
    .map_err(|e| rdb("range", e))?;
    let mut out = Vec::new();
    for item in iter {
        if out.len() >= range.limit {
            break;
        }
        let (k, v) = item.map_err(|e| rdb("range_next", e))?;
        out.push((k.value().to_vec(), v.value().to_vec()));
    }
    Ok(out)
}

impl StorageEngine for RedbStore {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let txn = self.db.begin_read().map_err(|e| rdb("begin_read", e))?;
        read_get(&txn, key)
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let txn = self.db.begin_read().map_err(|e| rdb("begin_read", e))?;
        read_scan(&txn, range)
    }

    fn commit(&self, batch: WriteBatch) -> Result<u64> {
        let txn = self.db.begin_write().map_err(|e| rdb("begin_write", e))?;
        {
            let mut table = txn.open_table(DATA).map_err(|e| rdb("open_table", e))?;
            for op in batch.iter() {
                match op {
                    WriteOp::Put(k, v) => {
                        table
                            .insert(k.as_slice(), v.as_slice())
                            .map_err(|e| rdb("insert", e))?;
                    }
                    WriteOp::Delete(k) => {
                        table.remove(k.as_slice()).map_err(|e| rdb("remove", e))?;
                    }
                }
            }
        }
        txn.commit().map_err(|e| rdb("commit", e))?;
        Ok(self.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn snapshot(&self) -> Result<Box<dyn ReadView>> {
        let txn = self.db.begin_read().map_err(|e| rdb("begin_read", e))?;
        Ok(Box::new(RedbSnapshot { txn }))
    }

    fn stats(&self) -> Result<Stats> {
        let bytes = std::fs::metadata(&self.path).map(|m| m.len()).ok();
        // Ask redb for its entry count; fall back to unknown if unavailable.
        let entries = (|| -> std::result::Result<u64, Error> {
            let txn = self.db.begin_read().map_err(|e| rdb("begin_read", e))?;
            let table = txn.open_table(DATA).map_err(|e| rdb("open_table", e))?;
            table.len().map_err(|e| rdb("len", e))
        })()
        .ok();
        Ok(Stats { entries, bytes })
    }

    fn flush(&self) -> Result<()> {
        // redb commits are durable (fsync) by default; nothing to do.
        Ok(())
    }

    fn backend(&self) -> &'static str {
        "redb"
    }
}

/// A consistent redb read transaction exposed as a [`ReadView`].
struct RedbSnapshot {
    txn: ReadTransaction,
}

impl ReadView for RedbSnapshot {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        read_get(&self.txn, key)
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        read_scan(&self.txn, range)
    }
}
