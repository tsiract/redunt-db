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
//! ## Scope (Phase 1 / P1.1)
//!
//! Records, transactions, queries, table registration, **index DDL** and
//! **projection DDL** are all wired end to end. A table plans against the index
//! set its DDL installed (never a silent full scan when an index exists), and a
//! write applies its committed-change feed to every `READY` projection on this
//! shard, so lag is reported from real state. The transaction managers commit
//! through the change-tracking decorator, which derives the durable feed from the
//! source commit itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_index::{fnv1a_64, IndexKind};
use redunt_projection::engine::DEFAULT_MAINTENANCE_LIMIT;
use redunt_projection::{
    ChangeTrackingStore, ProjectionDefinition, ProjectionEngine, ProjectionState,
};
use redunt_query::{Executor, IndexDescriptor, Predicate, QueryLimits, QuerySpec, SortKey};
use redunt_storage::keyspace::{catalog_key, prefix_upper_bound, KS_CATALOG};
use redunt_storage::{RangeSpec, RedbStore, StorageEngine};
use redunt_tx::{fault, FaultPoint, RecoveryReport, TransactionManager, TxError};

use crate::protocol::{
    CmpOp, ErrorCode, Request, Response, WireIndex, WirePage, WireProjection, WireRecord, WireRow,
};

/// Catalog entity discriminator for a table registration.
const ENTITY_TABLE: u64 = 1;

/// The transaction-manager engine type: the shared substrate decorated so every
/// committed source change records exactly one durable feed entry.
type Managed = ChangeTrackingStore<Arc<RedbStore>>;

/// A table hosted by a shard: its stable id and its transaction manager.
struct TableEntry {
    table_id: u64,
    manager: TransactionManager<Managed>,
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
    ) -> Result<(TransactionManager<Managed>, RecoveryReport), ShardError> {
        let wal_path = self.dir.join(format!("table-{table_id}.wal"));
        let engine = ChangeTrackingStore::new(self.engine.clone());
        let (manager, report) = TransactionManager::open(engine, &wal_path, table_id)?;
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
            // Authentication is a per-connection concern handled by the runtime's
            // handshake; it never routes to a shard (P1.4c).
            Request::AuthStart | Request::Authenticate { .. } => {
                return Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: "authentication is handled by the runtime, not a shard".into(),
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
            Request::CreateIndex {
                table,
                index_id,
                kind,
                columns,
            } => self.create_index(&table, index_id, kind, columns),
            Request::DropIndex { table, index_id } => self.drop_index(&table, index_id),
            Request::ListIndexes { table } => self.list_indexes(&table),
            Request::CreateProjection {
                table,
                definition,
                build,
            } => self.create_projection(&table, &definition, build),
            Request::DropProjection { name } => self.drop_projection(&name),
            Request::ListProjections => self.list_projections(),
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
        self.maintain_projections();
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
        self.maintain_projections();
        Ok(Response::Updated)
    }

    fn delete(&mut self, table: &str, id: RecordId) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let mut tx = entry.manager.begin();
        tx.delete(id)?;
        tx.commit()?;
        self.maintain_projections();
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
        // Plan against the index set this table's DDL actually installed, so a
        // usable index is always used — never a silent full scan. The executor
        // reads the same committed substrate the manager writes, because every
        // table's manager shares this shard's engine.
        let descriptor: Vec<IndexDescriptor> = entry
            .manager
            .indexes()
            .into_iter()
            .map(|cfg| IndexDescriptor {
                index_id: cfg.index_id,
                kind: cfg.kind,
                columns: cfg.columns,
            })
            .collect();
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

    // --- index DDL ------------------------------------------------------------

    /// The engine the projection subsystem operates over: the same shared
    /// substrate the transaction managers write, so a projection reads the real
    /// source records and the durable change feed this shard's managers derive.
    fn projection_engine(&self) -> ProjectionEngine<Arc<RedbStore>> {
        ProjectionEngine::new(self.engine.clone())
    }

    /// Declare (or, with `index_id == 0`, allocate and declare) a secondary index
    /// on `table` and backfill it over rows that already exist.
    fn create_index(
        &self,
        table: &str,
        index_id: u64,
        kind: IndexKind,
        columns: Vec<ColumnId>,
    ) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let index_id = if index_id == 0 {
            next_free_index_id(&entry.manager)
        } else {
            index_id
        };
        entry.manager.create_index(index_id, kind, columns)?;
        Ok(Response::IndexCreated { index_id })
    }

    /// Drop an index and every entry it owns.
    fn drop_index(&self, table: &str, index_id: u64) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let dropped = entry.manager.drop_index(index_id)?;
        Ok(Response::IndexDropped { dropped })
    }

    /// List the secondary indexes declared on `table`.
    fn list_indexes(&self, table: &str) -> Result<Response, ShardError> {
        let entry = self.entry(table)?;
        let indexes = entry
            .manager
            .indexes()
            .into_iter()
            .map(|cfg| WireIndex {
                index_id: cfg.index_id,
                kind: cfg.kind,
                columns: cfg.columns,
            })
            .collect();
        Ok(Response::Indexes(indexes))
    }

    // --- projection DDL -------------------------------------------------------

    /// Apply every committed source change to each `READY` projection on this
    /// shard, so lag reflects real state after a write.
    ///
    /// Best-effort: the source commit is already durable, so a projection
    /// maintenance failure must not fail the client's write — it surfaces as that
    /// projection's lag instead.
    fn maintain_projections(&self) {
        let engine = self.projection_engine();
        let Ok(entries) = engine.catalog().list() else {
            return;
        };
        for entry in entries {
            if entry.state == ProjectionState::Ready {
                // A crash here is one landing after the source commit is durable
                // but before this projection's maintenance advances: the derived
                // view must be stale (lagging), never corrupt, and must converge
                // once maintenance resumes.
                fault::fire(FaultPoint::DuringProjectionMaintenance);
                let _ = engine.maintain(entry.id, DEFAULT_MAINTENANCE_LIMIT);
            }
        }
    }

    /// Create a projection from its encoded definition, optionally backfilling it.
    /// `table` is the anchor table, used only for routing and the build horizon.
    fn create_projection(
        &self,
        table: &str,
        definition: &[u8],
        build: bool,
    ) -> Result<Response, ShardError> {
        let anchor_ts = self.entry(table)?.manager.visible_ts();
        let engine = self.projection_engine();
        let mut def = ProjectionDefinition::decode(definition)?;
        let id = engine.catalog().allocate_id()?;
        def.id = id;
        def.version = 1;
        engine.catalog().create(&def)?;
        let rows = if build {
            engine.build(id, anchor_ts)?.rows
        } else {
            0
        };
        Ok(Response::ProjectionCreated { id: id.0, rows })
    }

    /// Drop a projection by name, reclaiming its catalog metadata. Returns
    /// `dropped: false` when this shard hosts no such projection (so a broadcast
    /// to every shard can report the first that had it).
    fn drop_projection(&self, name: &str) -> Result<Response, ShardError> {
        let engine = self.projection_engine();
        let catalog = engine.catalog();
        let id = match catalog.entry_by_name(name) {
            Ok(entry) => entry.id,
            Err(redunt_projection::Error::NotFound(_)) => {
                return Ok(Response::ProjectionDropped { dropped: false });
            }
            Err(err) => return Err(err.into()),
        };
        catalog.delete(id)?;
        Ok(Response::ProjectionDropped { dropped: true })
    }

    /// Enumerate this shard's projections with their real state, row count and lag.
    fn list_projections(&self) -> Result<Response, ShardError> {
        let engine = self.projection_engine();
        let catalog = engine.catalog();
        let mut out = Vec::new();
        for entry in catalog.list()? {
            let def = catalog.definition(entry.id)?;
            let lag = engine.lag(entry.id)?;
            let rows = if entry.state == ProjectionState::Ready {
                engine.scan_rows(entry.id, usize::MAX)?.len() as u64
            } else {
                0
            };
            out.push(WireProjection {
                id: entry.id.0,
                name: entry.name.as_str().to_string(),
                state: entry.state.as_str().to_string(),
                source_tables: def.source_tables(),
                last_applied_source_commit: lag.last_applied_source_commit,
                pending_changes: lag.pending_changes,
                failed_update_count: lag.failed_update_count,
                rows,
                last_successful_sync_micros: lag.last_successful_sync_micros,
            });
        }
        Ok(Response::Projections(out))
    }
}

/// The next unused secondary-index id on `manager`, starting at 1.
fn next_free_index_id(manager: &TransactionManager<Managed>) -> u64 {
    manager
        .indexes()
        .iter()
        .map(|cfg| cfg.index_id)
        .max()
        .map_or(1, |max| max.saturating_add(1).max(1))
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
    /// A projection-engine failure.
    #[error("projection: {0}")]
    Projection(#[from] redunt_projection::Error),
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
            ShardError::Projection(redunt_projection::Error::NotFound(_)) => ErrorCode::NotFound,
            ShardError::Projection(redunt_projection::Error::AlreadyExists(_)) => {
                ErrorCode::Conflict
            }
            ShardError::Projection(redunt_projection::Error::InvalidDefinition(_))
            | ShardError::Projection(redunt_projection::Error::InvalidState(_))
            | ShardError::Projection(redunt_projection::Error::Unsupported(_)) => {
                ErrorCode::BadRequest
            }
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
    total.wal_bytes_replayed += report.wal_bytes_replayed;
    total.frames_replayed += report.frames_replayed;
    total.checkpoint_lsn = total.checkpoint_lsn.max(report.checkpoint_lsn);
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
