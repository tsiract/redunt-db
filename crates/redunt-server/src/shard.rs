//! One shard: an owner of storage, transactions, and indexes for a subset of the
//! tables, executed synchronously on its own thread (ADR-008 / WS6).
//!
//! A shard owns its [`RedbStore`] and one [`TransactionManager`] per table it
//! hosts, so there is **no shared mutable state** between shards: a request for a
//! table is handled entirely on the shard that owns it. Because a shard executes
//! requests one at a time on a single thread, transactions against a shard's
//! tables are naturally serialised — the optimistic conflict path is exercised
//! across the runtime's queueing, not by intra-shard parallelism.
//!
//! ## Scope (Phase 0 / M6)
//!
//! Records, transactions, queries, and table registration are wired. Index DDL
//! and projection DDL over the wire are **not** implemented in this milestone:
//! maintaining an index atomically with a record commit needs a commit-time hook
//! in the M3 transaction manager, which is the next increment. A table therefore
//! plans against an empty index set (a correct full scan), never a fabricated one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_index::fnv1a_64;
use redunt_query::{Executor, IndexDescriptor, Predicate, QueryLimits, QuerySpec, SortKey};
use redunt_storage::keyspace::{catalog_key, prefix_upper_bound, KS_CATALOG};
use redunt_storage::{RangeSpec, RedbStore, StorageEngine};
use redunt_tx::{RecoveryReport, TransactionManager, TxError};

use crate::protocol::{CmpOp, ErrorCode, Request, Response, WirePage, WireRecord, WireRow};

/// Catalog entity discriminator for a table registration.
const ENTITY_TABLE: u64 = 1;

/// A table hosted by a shard: its stable id and its transaction manager.
struct TableEntry {
    table_id: u64,
    manager: TransactionManager<Arc<RedbStore>>,
}

/// A shard and the tables it hosts.
pub struct Shard {
    index: usize,
    dir: PathBuf,
    engine: Arc<RedbStore>,
    tables: BTreeMap<String, TableEntry>,
    /// Per-query resource ceilings applied to every query this shard serves.
    limits: QueryLimits,
    /// The recovery work summed across every table replayed at open (WS10/M10).
    recovery: RecoveryReport,
}

/// The stable numeric id of a table name (never zero).
///
/// A pure function of the name, so routing and identity do not depend on any
/// shared counter and are reproduced identically after a restart.
pub fn table_id_for(name: &str) -> u64 {
    match fnv1a_64(name.as_bytes()) {
        0 => 1,
        h => h,
    }
}

/// The shard that owns `name`, for `shard_count` shards.
pub fn shard_for(name: &str, shard_count: usize) -> usize {
    debug_assert!(shard_count > 0);
    (table_id_for(name) % shard_count as u64) as usize
}

impl Shard {
    /// Open (or create) the shard at `data_dir/shard-<index>`, replaying every
    /// hosted table's WAL. `limits` are the per-query resource ceilings every
    /// query on this shard is held to.
    pub fn open(data_dir: &Path, index: usize, limits: QueryLimits) -> Result<Self, ShardError> {
        let dir = data_dir.join(format!("shard-{index}"));
        std::fs::create_dir_all(&dir)?;
        let engine = Arc::new(RedbStore::create(dir.join("store.redb"))?);
        let mut shard = Shard {
            index,
            dir,
            engine,
            tables: BTreeMap::new(),
            limits,
            recovery: RecoveryReport::default(),
        };
        shard.load_catalog()?;
        Ok(shard)
    }

    /// This shard's index within the runtime.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The recovery work summed across every table replayed when this shard was
    /// opened, for the WS10/M10 recovery metrics.
    pub fn recovery(&self) -> RecoveryReport {
        self.recovery
    }

    /// The names of the tables this shard currently hosts (sorted).
    pub fn table_names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    /// Rebuild the name → table map by scanning the persisted catalog.
    fn load_catalog(&mut self) -> Result<(), ShardError> {
        let start = vec![KS_CATALOG];
        let end = prefix_upper_bound(&start).ok_or(ShardError::CatalogBound)?;
        let entries = self
            .engine
            .scan(&RangeSpec::bounded(start, end, usize::MAX))?;
        for (key, value) in entries {
            if let Some(name) = parse_table_catalog_key(&key) {
                let mut pos = 0;
                let table_id =
                    read_uvarint(&value, &mut pos).map_err(|_| ShardError::CatalogValue)?;
                let (manager, report) = self.open_manager(table_id)?;
                accumulate_recovery(&mut self.recovery, &report);
                self.tables.insert(name, TableEntry { table_id, manager });
            }
        }
        Ok(())
    }

    /// Open the transaction manager for a table, replaying its WAL and returning
    /// what recovery did (for the WS10/M10 recovery metrics).
    fn open_manager(
        &self,
        table_id: u64,
    ) -> Result<(TransactionManager<Arc<RedbStore>>, RecoveryReport), ShardError> {
        let wal_path = self.dir.join(format!("table-{table_id}.wal"));
        let (manager, report) = TransactionManager::open(self.engine.clone(), &wal_path, table_id)?;
        Ok((manager, report))
    }

    /// Handle one request destined for this shard. Never panics: every failure is
    /// returned as a typed [`Response::Error`].
    pub fn handle(&mut self, req: Request) -> Response {
        let outcome = match req {
            Request::Ping => return Response::Pong,
            // Health is a runtime-wide question (uptime, commits across shards);
            // the runtime answers it before a request ever reaches a shard, so
            // reaching this arm is a programming error, reported not faked.
            Request::Health => {
                return Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: "health is answered by the runtime, not a shard".into(),
                };
            }
            Request::ListTables => {
                return Response::Tables(self.table_names());
            }
            // Operational requests (readiness, metrics, placement, projection
            // lag) span the runtime; they are answered before reaching a shard.
            Request::Ready | Request::Metrics | Request::Placement | Request::ProjectionLag => {
                return Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: "operational requests are answered by the runtime, not a shard".into(),
                };
            }
            Request::CreateTable { name } => self.create_table(&name),
            Request::Insert { table, records } => self.insert(&table, records),
            Request::Get { table, id } => self.get(&table, id),
            Request::Update { table, id, fields } => self.update(&table, id, fields),
            Request::Delete { table, id } => self.delete(&table, id),
            Request::Query {
                table,
                predicate,
                sort,
                limit,
                cursor,
            } => self.query(&table, &predicate, &sort, limit, cursor),
        };
        match outcome {
            Ok(resp) => resp,
            Err(err) => err.into_response(),
        }
    }

    fn create_table(&mut self, name: &str) -> Result<Response, ShardError> {
        if let Some(entry) = self.tables.get(name) {
            return Ok(Response::TableCreated {
                table_id: entry.table_id,
            });
        }
        let table_id = table_id_for(name);
        // Persist the catalog entry before opening the manager, so a crash after
        // this point yields an empty (but present) table rather than a lost one.
        let mut batch = redunt_storage::WriteBatch::new();
        let mut value = Vec::new();
        write_uvarint(&mut value, table_id);
        batch.put(catalog_key(ENTITY_TABLE, name), value);
        self.engine.commit(batch)?;
        let (manager, report) = self.open_manager(table_id)?;
        accumulate_recovery(&mut self.recovery, &report);
        self.tables
            .insert(name.to_string(), TableEntry { table_id, manager });
        Ok(Response::TableCreated { table_id })
    }

    fn entry(&self, table: &str) -> Result<&TableEntry, ShardError> {
        self.tables.get(table).ok_or(ShardError::UnknownTable)
    }

    fn insert(
        &mut self,
        table: &str,
        records: Vec<Vec<(ColumnId, Value)>>,
    ) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let mut tx = entry.manager.begin();
        let mut ids = Vec::with_capacity(records.len());
        for fields in records {
            ids.push(tx.insert(fields)?);
        }
        tx.commit()?;
        Ok(Response::Inserted(ids))
    }

    fn get(&self, table: &str, id: RecordId) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let record = entry.manager.read(id)?;
        Ok(Response::Record(record.map(to_wire_record)))
    }

    fn update(
        &mut self,
        table: &str,
        id: RecordId,
        fields: Vec<(ColumnId, Value)>,
    ) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let mut tx = entry.manager.begin();
        tx.update(id, fields)?;
        tx.commit()?;
        Ok(Response::Updated)
    }

    fn delete(&mut self, table: &str, id: RecordId) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let mut tx = entry.manager.begin();
        tx.delete(id)?;
        tx.commit()?;
        Ok(Response::Deleted)
    }

    fn query(
        &self,
        table: &str,
        predicate: &[crate::protocol::WireCmp],
        sort: &[crate::protocol::WireSort],
        limit: Option<usize>,
        cursor: Option<Vec<u8>>,
    ) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let spec = QuerySpec {
            table_id: entry.table_id,
            predicate: build_predicate(predicate),
            sort: sort
                .iter()
                .map(|s| SortKey {
                    column: s.column,
                    direction: if s.ascending {
                        redunt_query::Direction::Asc
                    } else {
                        redunt_query::Direction::Desc
                    },
                })
                .collect(),
            columns: None,
            limit,
            cursor,
            snapshot_ts: None,
            limits: self.limits,
        };
        // No index DDL yet, so an empty descriptor set plans a (correct) full
        // scan; the executor reads the same committed substrate the manager
        // writes, because every table's manager shares this shard's engine.
        let descriptor: Vec<IndexDescriptor> = Vec::new();
        let executor = Executor::with_indexes(&*self.engine, descriptor);
        let page = executor.execute(&spec)?;
        Ok(Response::Page(WirePage {
            rows: page
                .rows
                .into_iter()
                .map(|row| WireRow {
                    id: row.id,
                    values: row.values,
                })
                .collect(),
            next_cursor: page.next_cursor,
            scanned: page.scanned,
        }))
    }
}

/// A shard-level error, mapped to a [`Response::Error`].
#[derive(Debug, thiserror::Error)]
pub enum ShardError {
    /// The addressed table is not registered on this shard.
    #[error("unknown table")]
    UnknownTable,
    /// A storage failure.
    #[error("storage: {0}")]
    Storage(#[from] redunt_storage::Error),
    /// A transaction failure (conflict, not-found, …).
    #[error("tx: {0}")]
    Tx(#[from] TxError),
    /// A query failure.
    #[error("query: {0}")]
    Query(#[from] redunt_query::Error),
    /// A filesystem failure creating the shard directory.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The catalog prefix had no upper bound (only possible for an all-`0xff` key).
    #[error("catalog prefix bound overflow")]
    CatalogBound,
    /// A catalog value was not a valid table id.
    #[error("malformed catalog value")]
    CatalogValue,
}

impl ShardError {
    /// Map this error to a typed wire response.
    pub fn into_response(self) -> Response {
        let code = match &self {
            ShardError::UnknownTable => ErrorCode::UnknownTable,
            ShardError::Tx(TxError::NotFound { .. }) => ErrorCode::NotFound,
            ShardError::Tx(TxError::AlreadyExists { .. })
            | ShardError::Tx(TxError::Conflict { .. }) => ErrorCode::Conflict,
            ShardError::Query(redunt_query::Error::ResourceLimit(_)) => ErrorCode::ResourceLimit,
            ShardError::Query(redunt_query::Error::Unsupported(_))
            | ShardError::Query(redunt_query::Error::InvalidQuery(_))
            | ShardError::Query(redunt_query::Error::InvalidCursor(_)) => ErrorCode::BadRequest,
            _ => ErrorCode::Internal,
        };
        Response::Error {
            code: code as u16,
            message: self.to_string(),
        }
    }
}

/// Parse a `0x04 || varint(entity) || name` table catalog key into its name, or
/// `None` when the key is not a table registration.
fn parse_table_catalog_key(key: &[u8]) -> Option<String> {
    if key.first() != Some(&KS_CATALOG) {
        return None;
    }
    let mut pos = 1;
    let entity = read_uvarint(key, &mut pos).ok()?;
    if entity != ENTITY_TABLE {
        return None;
    }
    std::str::from_utf8(&key[pos..]).ok().map(str::to_string)
}

/// Build a conjunctive [`Predicate`] from wire comparisons (`None` when empty).
fn build_predicate(cmps: &[crate::protocol::WireCmp]) -> Option<Predicate> {
    if cmps.is_empty() {
        return None;
    }
    let parts: Vec<Predicate> = cmps
        .iter()
        .filter_map(|c| {
            let value = c.value.clone();
            Some(match (c.op, value) {
                (CmpOp::Eq, Some(v)) => Predicate::Eq(c.column, v),
                (CmpOp::Ne, Some(v)) => Predicate::Ne(c.column, v),
                (CmpOp::Lt, Some(v)) => Predicate::Lt(c.column, v),
                (CmpOp::Le, Some(v)) => Predicate::Le(c.column, v),
                (CmpOp::Gt, Some(v)) => Predicate::Gt(c.column, v),
                (CmpOp::Ge, Some(v)) => Predicate::Ge(c.column, v),
                (CmpOp::IsNull, _) => Predicate::IsNull(c.column),
                (CmpOp::IsNotNull, _) => Predicate::IsNotNull(c.column),
                // A value-carrying op with no operand cannot be honoured.
                _ => return None,
            })
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(Predicate::And(parts))
    }
}

/// Convert a stored record into its wire form.
fn to_wire_record(record: redunt_core::Record) -> WireRecord {
    WireRecord {
        id: record.id,
        fields: record.fields,
    }
}

/// Sum `report` into a running `total`, so a shard's recovery metrics cover every
/// table it replayed at open.
pub(crate) fn accumulate_recovery(total: &mut RecoveryReport, report: &RecoveryReport) {
    total.committed_txs += report.committed_txs;
    total.discarded_txs += report.discarded_txs;
    total.replayed_records += report.replayed_records;
    total.truncated_bytes += report.truncated_bytes;
    total.wal_format_version = total.wal_format_version.max(report.wal_format_version);
    total.max_commit_ts = total.max_commit_ts.max(report.max_commit_ts);
    total.max_tx_id = total.max_tx_id.max(report.max_tx_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn shard(dir: &Path) -> Shard {
        Shard::open(dir, 0, QueryLimits::default()).unwrap()
    }

    #[test]
    fn table_ids_are_stable_and_nonzero() {
        assert_eq!(table_id_for("users"), table_id_for("users"));
        assert_ne!(table_id_for("users"), 0);
        assert_ne!(table_id_for("users"), table_id_for("orders"));
    }

    #[test]
    fn create_insert_get_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let mut s = shard(tmp.path());
        assert_eq!(
            s.handle(Request::CreateTable {
                name: "users".into()
            }),
            Response::TableCreated {
                table_id: table_id_for("users")
            }
        );
        let resp = s.handle(Request::Insert {
            table: "users".into(),
            records: vec![vec![(ColumnId(2), Value::Int(7))]],
        });
        let ids = match resp {
            Response::Inserted(ids) => ids,
            other => panic!("expected Inserted, got {other:?}"),
        };
        assert_eq!(ids.len(), 1);
        let got = s.handle(Request::Get {
            table: "users".into(),
            id: ids[0],
        });
        match got {
            Response::Record(Some(r)) => {
                assert_eq!(r.fields, vec![(ColumnId(2), Value::Int(7))]);
            }
            other => panic!("expected record, got {other:?}"),
        }
    }

    #[test]
    fn unknown_table_is_a_typed_error() {
        let tmp = TempDir::new().unwrap();
        let mut s = shard(tmp.path());
        match s.handle(Request::Get {
            table: "missing".into(),
            id: RecordId::new_v7(),
        }) {
            Response::Error { code, .. } => assert_eq!(code, ErrorCode::UnknownTable as u16),
            other => panic!("expected error, got {other:?}"),
        }
    }
}
