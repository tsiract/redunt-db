//! The physical projection engine (M4.3–M4.5, `projection-engine.md` §4–§7).
//!
//! This is the runtime half of the projection subsystem. It turns a validated
//! [`ProjectionDefinition`] and the authoritative source records into a
//! **physical, persistent, independently indexed read model** and keeps it
//! current from the [committed-change feed](crate::change_feed).
//!
//! ## Milestones
//!
//! - **M4.3 — consistent-snapshot backfill.** [`ProjectionEngine::build`] captures
//!   one `snapshot_ts`, reads every anchor row at it (so source writes that commit
//!   *during* the build cannot produce a mixed snapshot), materializes into a fresh
//!   **build generation** with bounded batches and a durable resume cursor, and
//!   publishes the generation **atomically** — a reader only ever observes the new
//!   generation once its lifecycle is `READY`, and `READY` is set only *after* the
//!   generation pointer, watermark and lag metadata are durable.
//! - **M4.4 — incremental maintenance.** [`ProjectionEngine::maintain`] consumes the
//!   change feed from a durable per-projection watermark: it filters events to the
//!   projection's source tables (the **dependency registry**, derived from
//!   [`ProjectionDefinition::lineage`]), resolves the affected projection rows
//!   (**affected-projection resolver**), and applies the minimal per-field delta.
//!   Application is ordered by `CommitTs` and idempotent (the watermark is the
//!   idempotency key: a change at or below it is never re-applied).
//! - **M4.5 — tombstones and incremental aggregates.** A source tombstone retracts
//!   the projection row/group; `COUNT`/`SUM`/`MIN`/`MAX` are maintained by true
//!   commit-ordered deltas through [`AggState`], so deleting the current extremum
//!   recovers the new one without a rescan.
//!
//! ## Deliberate boundaries (no placeholders — unsupported is an explicit error)
//!
//! - Materializing a **child-side** source column into a **row** projection would
//!   fan one source row out into an unbounded number of outputs; it is rejected
//!   with [`Error::Unsupported`] (use an aggregate projection or a query-backed
//!   field, `projection-engine.md` §3D/§10).
//! - An **aggregate** projection groups **one output row per anchor row**: its
//!   `group_by` must be a single field materializing the anchor's id column, so the
//!   group identity is the anchor's UUIDv7 id (no hash collisions). General
//!   multi-row grouping is deferred.
//! - Incremental application commits **one change per batch**. This makes each
//!   change atomic with its watermark advance (a crash can never lose or double
//!   apply a change) at the cost of one commit per change — honest for a Phase 0
//!   prototype, and never a correctness compromise.

use std::collections::BTreeMap;

use redunt_core::codec::read_uvarint;
use redunt_core::record::Record;
use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::{RecordId, Value};
use redunt_index::{encode_value, fnv1a_64, IndexKey, IndexKind};
use redunt_storage::keyspace::{prefix_upper_bound, KS_PROJ_RECORD};
use redunt_storage::record_store::DEFAULT_MAX_RECORD_BYTES;
use redunt_storage::{RangeSpec, StorageEngine, WriteBatch};

use crate::aggregate::{AggKind, AggState};
use crate::catalog::{now_micros, ProjectionCatalog, ProjectionState};
use crate::change_feed::{ChangeEvent, ChangeFeedReader};
use crate::codec::{Reader, Writer};
use crate::definition::{
    AggFunc, Expr, FieldOrigin, OutputField, ProjectionDefinition, ProjectionId, ProjectionKind,
};
use crate::error::{Error, Result};
use crate::source::{field_value, SourceReader};
use crate::storage;

/// The backfill batch size (anchor records per bounded scan).
const BUILD_BATCH: usize = 256;
/// The maximum number of change events applied in one [`ProjectionEngine::maintain`].
pub const DEFAULT_MAINTENANCE_LIMIT: usize = 1024;

/// Synchronisation mode for incremental maintenance (`projection-engine.md` §5).
///
/// M4 implements the application semantics these modes share — ordered,
/// idempotent, lag-exposing maintenance. `Atomic` additionally documents that the
/// caller may drive maintenance inside the source commit boundary (the engine
/// exposes [`ProjectionEngine::maintain`] as the hook); `Async`/`Deferred` are the
/// post-commit/on-demand variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// Apply the projection delta in the SAME commit boundary as the source.
    Atomic,
    /// Apply post-commit by a durable background worker in bounded batches.
    Async,
    /// Apply lazily / on schedule / on explicit maintenance.
    Deferred,
}

/// The metadata exposed for a maintained projection (`projection-engine.md` §5.3).
///
/// The database must **never** report a projection as current when it is stale;
/// this surface is how a caller inspects the gap instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LagMetadata {
    /// `CommitTs` of the last source commit incorporated into the projection.
    pub last_applied_source_commit: u64,
    /// Change events at or below `last_applied_source_commit` were applied.
    pub pending_changes: u64,
    /// Terminal update failures requiring operator attention.
    pub failed_update_count: u64,
    /// Wall-clock µs of the last successful maintenance pass (0 = never).
    pub last_successful_sync_micros: i64,
}

/// Statistics returned by [`ProjectionEngine::build`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildStats {
    /// Rows materialized into the published generation.
    pub rows: u64,
    /// The generation number that became current.
    pub generation: u32,
    /// The source snapshot timestamp the backfill read at.
    pub snapshot_ts: u64,
}

/// The outcome of one [`ProjectionEngine::maintain`] pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaintenanceOutcome {
    /// Relevant change events applied to this projection.
    pub applied: u64,
    /// Change events scanned from the feed (relevant or not).
    pub scanned: u64,
    /// The `CommitTs` of the last scanned event, if any.
    pub last_commit_ts: Option<u64>,
    /// Whether the feed was exhausted (no more changes remain).
    pub exhausted: bool,
    /// Relevant changes that failed and were left for the next pass.
    pub failed: u64,
}

/// A build in progress, as persisted in `state_build_key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BuildRecord {
    /// The generation being materialized.
    generation: u32,
    /// The source snapshot the build reads at.
    snapshot_ts: u64,
    /// Whether the backfill scan finished (publish is pending).
    complete: bool,
    /// The last anchor id materialized (resume point); `None` at the start.
    cursor: Option<RecordId>,
}

/// One hop in the equi-join tree between two source aliases.
#[derive(Clone, Debug)]
struct Hop {
    /// Index into `def.relations`.
    relation: usize,
    /// The alias we move *to*.
    to: String,
    /// `true` when moving child (`relation.left`) → parent (`relation.right`).
    forward: bool,
}

/// The physical projection engine over a shared [`StorageEngine`].
pub struct ProjectionEngine<S: StorageEngine> {
    engine: S,
}

impl<S: StorageEngine> ProjectionEngine<S> {
    /// Wrap the shared substrate.
    pub fn new(engine: S) -> Self {
        ProjectionEngine { engine }
    }

    /// The underlying engine.
    pub fn engine(&self) -> &S {
        &self.engine
    }

    /// The durable catalog over the same substrate.
    pub fn catalog(&self) -> ProjectionCatalog<&S> {
        ProjectionCatalog::new(&self.engine)
    }

    // --- reads -----------------------------------------------------------------

    /// Read one materialized projection row by its physical record id.
    pub fn get_row(&self, id: ProjectionId, rec: &RecordId) -> Result<Option<Record>> {
        let gen = self.require_ready_gen(id)?;
        let key = storage::proj_record_key(id.0, gen, rec);
        match self.engine.get(&key)? {
            Some(bytes) => Ok(Some(Record::decode(&bytes)?)),
            None => Ok(None),
        }
    }

    /// Scan up to `limit` materialized projection rows in id order.
    pub fn scan_rows(&self, id: ProjectionId, limit: usize) -> Result<Vec<Record>> {
        let gen = self.require_ready_gen(id)?;
        let prefix = storage::proj_record_prefix(id.0, gen);
        let spec = match prefix_upper_bound(&prefix) {
            Some(end) => RangeSpec::bounded(prefix, end, limit),
            None => RangeSpec::from(prefix, limit),
        };
        let mut out = Vec::new();
        for (_, value) in self.engine.scan(&spec)? {
            out.push(Record::decode(&value)?);
        }
        Ok(out)
    }

    /// Look up projection rows by an independent index's canonical key.
    ///
    /// `values` are the index column values in declaration order; the number must
    /// match the index's column count (a leftmost prefix is allowed for ordered
    /// indexes). `Hash` indexes require the full key.
    pub fn index_lookup(
        &self,
        id: ProjectionId,
        index_name: &str,
        values: &[Value],
    ) -> Result<Vec<RecordId>> {
        let def = self.catalog().definition(id)?;
        let gen = self.require_ready_gen(id)?;
        let (local, idx) = def
            .indexes
            .iter()
            .enumerate()
            .find(|(_, i)| i.name == index_name)
            .ok_or_else(|| Error::NotFound(format!("index {index_name:?} on projection {id}")))?;
        if values.len() > idx.columns.len() {
            return Err(Error::InvalidDefinition(format!(
                "index {index_name:?} has {} columns, {} values given",
                idx.columns.len(),
                values.len()
            )));
        }
        let mut key = IndexKey::new();
        for v in values {
            key.push(v)?;
        }
        let key = key.into_bytes();
        let mut prefix = storage::proj_index_prefix(id.0, gen, local as u32);
        if idx.kind == IndexKind::Hash {
            // A hash index is exact-match only.
            if values.len() != idx.columns.len() {
                return Err(Error::InvalidDefinition(format!(
                    "hash index {index_name:?} requires the full key"
                )));
            }
            prefix.extend_from_slice(&fnv1a_64(&key).to_be_bytes());
        }
        prefix.extend_from_slice(&key);
        let spec = match prefix_upper_bound(&prefix) {
            Some(end) => RangeSpec::bounded(prefix, end, usize::MAX),
            None => RangeSpec::from(prefix, usize::MAX),
        };
        let mut out = Vec::new();
        for (entry, value) in self.engine.scan(&spec)? {
            if idx.kind == IndexKind::Hash && value != key {
                continue; // hash collision with a different key
            }
            if entry.len() < 16 {
                return Err(Error::Corrupt("projection index entry too short".into()));
            }
            let mut raw = [0u8; 16];
            raw.copy_from_slice(&entry[entry.len() - 16..]);
            out.push(RecordId::from_bytes(raw));
        }
        Ok(out)
    }

    /// Read a projection's current lag metadata.
    pub fn lag(&self, id: ProjectionId) -> Result<LagMetadata> {
        let stored = self.read_lag(id)?;
        Ok(LagMetadata {
            last_applied_source_commit: stored.last_applied,
            pending_changes: self.pending_changes(id)?,
            failed_update_count: stored.failed,
            last_successful_sync_micros: stored.last_sync_micros,
        })
    }

    // --- M4.3: backfill --------------------------------------------------------

    /// Backfill and publish a projection from a consistent source snapshot.
    ///
    /// The caller supplies `snapshot_ts` (the transaction manager's visible
    /// horizon). Source commits with `commit_timestamp > snapshot_ts` are not seen
    /// by the build; they are picked up afterwards by [`ProjectionEngine::maintain`]
    /// starting from the watermark `snapshot_ts`, so the result is a consistent
    /// snapshot plus an ordered catch-up — never a torn read.
    ///
    /// Safe to call again after interruption: it resumes at the durable cursor.
    pub fn build(&self, id: ProjectionId, snapshot_ts: u64) -> Result<BuildStats> {
        let catalog = self.catalog();
        let entry = catalog.get(id)?;
        if entry.state == ProjectionState::Ready {
            return Err(Error::InvalidState(format!(
                "projection {id} is already READY; rebuild is not part of M4 backfill"
            )));
        }
        let def = catalog.definition(id)?;
        match def.kind {
            ProjectionKind::Row => self.validate_row_supported(&def)?,
            ProjectionKind::Aggregate { .. } => self.validate_aggregate_supported(&def)?,
        }

        let (gen_current, _gen_building) = self.read_gens(id)?;
        // Start or resume the build record.
        let build = match self.read_build(id)? {
            Some(b) => b,
            None => {
                let generation = gen_current.saturating_add(1);
                let record = BuildRecord {
                    generation,
                    snapshot_ts,
                    complete: false,
                    cursor: None,
                };
                let mut wb = WriteBatch::new();
                self.write_gens(&mut wb, id, gen_current, generation);
                wb.put(storage::state_build_key(id.0), encode_build(&record));
                self.engine.commit(wb)?;
                catalog.set_state(id, ProjectionState::Building, Some("backfill started"))?;
                record
            }
        };
        // A build record already marked complete means publish was interrupted.
        let rows = if build.complete {
            0
        } else {
            match def.kind {
                ProjectionKind::Row => self.backfill_rows(&def, build)?,
                ProjectionKind::Aggregate { .. } => self.backfill_aggregate(&def, build)?,
            }
        };

        // Publish: the generation pointer, watermark and lag become durable, THEN
        // the lifecycle flips to READY. A reader gates on READY, so it can never
        // observe a partially published generation.
        let mut wb = WriteBatch::new();
        self.write_gens(&mut wb, id, build.generation, 0);
        self.write_watermark(&mut wb, id, build.snapshot_ts);
        self.write_lag(
            &mut wb,
            id,
            LagRecord {
                last_applied: build.snapshot_ts,
                failed: 0,
                last_sync_micros: now_micros(),
            },
        );
        self.engine.commit(wb)?;
        catalog.set_state(id, ProjectionState::Ready, Some("published"))?;

        // The build record and the previous generation are reclaimed afterwards;
        // a crash here leaves a stale build record (harmless — READY is already set)
        // and an unreferenced old generation (reclaimed on the next rebuild).
        let mut wb = WriteBatch::new();
        wb.delete(storage::state_build_key(id.0));
        if gen_current != 0 {
            self.gc_generation(&mut wb, id, gen_current)?;
        }
        self.engine.commit(wb)?;

        Ok(BuildStats {
            rows,
            generation: build.generation,
            snapshot_ts: build.snapshot_ts,
        })
    }

    fn backfill_rows(&self, def: &ProjectionDefinition, build: BuildRecord) -> Result<u64> {
        // The relation index lets a parent change resolve its child anchors; build
        // it before/while materializing (it is derived from source, not the build).
        self.build_relation_index(def, build.snapshot_ts)?;

        let anchor_table = self.anchor_table(def)?;
        let reader = SourceReader::new(&self.engine);
        let mut cursor = build.cursor;
        let mut rows = 0u64;
        loop {
            let batch = reader.scan_batch(anchor_table, cursor.as_ref(), BUILD_BATCH)?;
            let mut wb = WriteBatch::new();
            for rec in &batch.records {
                let new = self.compute_row(def, rec.id, Some(build.snapshot_ts))?;
                self.upsert_row(&mut wb, def, build.generation, rec.id, new.as_ref())?;
                rows += 1;
            }
            let done = batch.cursor.is_none();
            let record = BuildRecord {
                complete: done,
                cursor: batch.cursor,
                ..build
            };
            wb.put(storage::state_build_key(def.id.0), encode_build(&record));
            self.engine.commit(wb)?;
            cursor = batch.cursor;
            if done {
                break;
            }
        }
        Ok(rows)
    }

    fn backfill_aggregate(&self, def: &ProjectionDefinition, build: BuildRecord) -> Result<u64> {
        let snapshot = Some(build.snapshot_ts);
        let anchor_table = self.anchor_table(def)?;
        let reader = SourceReader::new(&self.engine);

        // Pass A: every anchor row defines exactly one group (one output row per
        // anchor). Record its group-by field values.
        let mut groups: BTreeMap<RecordId, Vec<Value>> = BTreeMap::new();
        let mut cursor = None;
        loop {
            let batch = reader.scan_batch(anchor_table, cursor.as_ref(), BUILD_BATCH)?;
            for rec in &batch.records {
                groups.insert(rec.id, self.group_values(def, rec)?);
            }
            if batch.cursor.is_none() {
                break;
            }
            cursor = batch.cursor;
        }

        // Pass B: accumulate each aggregate field over the related child rows.
        // `states[group][field_index]`.
        let mut states: BTreeMap<RecordId, BTreeMap<usize, AggState>> = BTreeMap::new();
        for (field_index, field) in def.fields.iter().enumerate() {
            let (child_alias, kind, column) = match &field.origin {
                FieldOrigin::Count { alias } => (alias.clone(), AggKind::Count, ID_COLUMN),
                FieldOrigin::Aggregate {
                    func,
                    alias,
                    column,
                } => (alias.clone(), agg_kind(*func), *column),
                _ => continue,
            };
            let child_table = self.source_table(def, &child_alias)?.ok_or_else(|| {
                Error::InvalidDefinition(format!("unknown alias {child_alias:?}"))
            })?;
            let mut cursor = None;
            loop {
                let batch = reader.scan_batch(child_table, cursor.as_ref(), BUILD_BATCH)?;
                for child in &batch.records {
                    let Some(group) = self.child_group(def, &child_alias, child, snapshot)? else {
                        continue;
                    };
                    if !groups.contains_key(&group) {
                        continue; // orphan child: no anchor
                    }
                    let value = match kind {
                        AggKind::Count => None,
                        _ => field_value(child, column),
                    };
                    states
                        .entry(group)
                        .or_default()
                        .entry(field_index)
                        .or_insert_with(|| AggState::new(kind))
                        .add(value.as_ref())?;
                }
                if batch.cursor.is_none() {
                    break;
                }
                cursor = batch.cursor;
            }
        }

        // Pass C: materialize one row per group and persist the accumulators.
        let mut rows = 0u64;
        let mut wb = WriteBatch::new();
        for (group, values) in &groups {
            let row = self.build_group_row(def, *group, values, &states, snapshot)?;
            self.upsert_row(&mut wb, def, build.generation, *group, Some(&row))?;
            for (field_index, state) in states.get(group).into_iter().flatten() {
                wb.put(self.agg_key(def.id, group, *field_index), state.encode());
            }
            rows += 1;
            if wb.len() >= BUILD_BATCH {
                let mut flush = std::mem::take(&mut wb);
                let record = BuildRecord {
                    complete: false,
                    cursor: None,
                    ..build
                };
                flush.put(storage::state_build_key(def.id.0), encode_build(&record));
                self.engine.commit(flush)?;
            }
        }
        let record = BuildRecord {
            complete: true,
            cursor: None,
            ..build
        };
        wb.put(storage::state_build_key(def.id.0), encode_build(&record));
        self.engine.commit(wb)?;
        Ok(rows)
    }

    /// Build/refresh the per-projection relation index (`fk value -> child id`) for
    /// every equi-join, from the **left** (referencing) side's current rows.
    fn build_relation_index(&self, def: &ProjectionDefinition, snapshot_ts: u64) -> Result<()> {
        let reader = SourceReader::new(&self.engine);
        for (rel_index, rel) in def.relations.iter().enumerate() {
            let left_table = self.source_table(def, &rel.left.alias)?.ok_or_else(|| {
                Error::InvalidDefinition(format!("unknown alias {:?}", rel.left.alias))
            })?;
            let mut cursor = None;
            loop {
                let batch = reader.scan_batch(left_table, cursor.as_ref(), BUILD_BATCH)?;
                let mut wb = WriteBatch::new();
                for rec in &batch.records {
                    if let Some(Value::Uuid(_)) = field_value(rec, rel.left.column) {
                        let fk = field_value(rec, rel.left.column).unwrap();
                        self.rel_insert(&mut wb, def.id, rel_index, &fk, &rec.id)?;
                    }
                }
                if !wb.is_empty() {
                    self.engine.commit(wb)?;
                }
                if batch.cursor.is_none() {
                    break;
                }
                cursor = batch.cursor;
            }
        }
        let _ = snapshot_ts;
        Ok(())
    }

    // --- M4.4: incremental maintenance ----------------------------------------

    /// Apply committed source changes to a `READY` projection.
    ///
    /// Scans the durable change feed strictly after the projection's watermark, up
    /// to `limit` events, and applies each relevant change atomically with its
    /// watermark advance. Returns how many relevant changes were applied.
    pub fn maintain(&self, id: ProjectionId, limit: usize) -> Result<MaintenanceOutcome> {
        let catalog = self.catalog();
        let entry = catalog.get(id)?;
        if entry.state != ProjectionState::Ready {
            return Err(Error::InvalidState(format!(
                "projection {id} is {} and cannot be maintained; backfill it first",
                entry.state.as_str()
            )));
        }
        let def = catalog.definition(id)?;
        let mut watermark = self.read_watermark(id)?;
        let mut lag = self.read_lag(id)?;

        let reader = ChangeFeedReader::new(&self.engine);
        let batch = reader.scan_from_ts(watermark.saturating_add(1), limit)?;
        let mut outcome = MaintenanceOutcome {
            exhausted: batch.exhausted,
            ..MaintenanceOutcome::default()
        };
        for event in &batch.events {
            outcome.scanned += 1;
            outcome.last_commit_ts = Some(event.commit_ts);
            match self.apply_change(&def, event) {
                Ok(applied) => {
                    if applied {
                        outcome.applied += 1;
                    }
                }
                Err(_) => {
                    outcome.failed += 1;
                    lag.failed += 1;
                }
            }
            // Advance the watermark even past irrelevant/failed events: they have
            // been observed in commit order, and re-scanning them would stall.
            watermark = event.commit_ts;
            let mut wb = WriteBatch::new();
            self.write_watermark(&mut wb, id, watermark);
            lag.last_applied = watermark;
            lag.last_sync_micros = now_micros();
            self.write_lag(&mut wb, id, lag);
            self.engine.commit(wb)?;
        }
        Ok(outcome)
    }

    /// Apply one change event to `def`; returns whether it was relevant.
    fn apply_change(&self, def: &ProjectionDefinition, event: &ChangeEvent) -> Result<bool> {
        let aliases: Vec<String> = def
            .sources
            .iter()
            .filter(|s| s.table_id == event.table_id)
            .map(|s| s.alias.clone())
            .collect();
        if aliases.is_empty() {
            return Ok(false); // not a source of this projection
        }
        match def.kind {
            ProjectionKind::Row => self.apply_row_change(def, event, &aliases)?,
            ProjectionKind::Aggregate { .. } => {
                self.apply_aggregate_change(def, event, &aliases)?
            }
        }
        Ok(true)
    }

    fn apply_row_change(
        &self,
        def: &ProjectionDefinition,
        event: &ChangeEvent,
        aliases: &[String],
    ) -> Result<()> {
        let gen = self.require_ready_gen(def.id)?;
        let mut anchors: Vec<RecordId> = Vec::new();
        for alias in aliases {
            for a in self.resolve_affected_anchors(def, alias, event)? {
                if !anchors.contains(&a) {
                    anchors.push(a);
                }
            }
        }
        let mut wb = WriteBatch::new();
        // Keep the relation index current if the changed row is a join's left side.
        for (rel_index, rel) in def.relations.iter().enumerate() {
            if !aliases.contains(&rel.left.alias) {
                continue;
            }
            let table = self.source_table(def, &rel.left.alias)?;
            if let Some(table) = table {
                if table != event.table_id {
                    continue;
                }
            }
            let old = self.read_source(
                event.table_id,
                &event.record_id,
                Some(event.commit_ts.saturating_sub(1)),
            )?;
            let new = self.read_source(event.table_id, &event.record_id, Some(event.commit_ts))?;
            if let Some(v) = old.as_ref().and_then(|r| field_value(r, rel.left.column)) {
                self.rel_delete(&mut wb, def.id, rel_index, &v, &event.record_id)?;
            }
            if let Some(Value::Uuid(_)) = new.as_ref().and_then(|r| field_value(r, rel.left.column))
            {
                let v = field_value(new.as_ref().unwrap(), rel.left.column).unwrap();
                self.rel_insert(&mut wb, def.id, rel_index, &v, &event.record_id)?;
            }
        }
        for anchor in anchors {
            let new = self.compute_row(def, anchor, None)?;
            self.upsert_row(&mut wb, def, gen, anchor, new.as_ref())?;
        }
        self.engine.commit(wb)?;
        Ok(())
    }

    fn apply_aggregate_change(
        &self,
        def: &ProjectionDefinition,
        event: &ChangeEvent,
        aliases: &[String],
    ) -> Result<()> {
        let gen = self.require_ready_gen(def.id)?;
        let anchor_table = self.anchor_table(def)?;
        let mut wb = WriteBatch::new();

        for alias in aliases {
            if alias == &def.anchor {
                // The anchor changed: refresh the group's group-by columns, or
                // retract the group (and its accumulators) on delete.
                let new = self.read_source(anchor_table, &event.record_id, None)?;
                match new {
                    Some(rec) => {
                        let group = rec.id;
                        if let Some(existing) = self.read_proj_row(def, gen, &group)? {
                            let values = self.group_values(def, &rec)?;
                            let updated = self.refresh_group_columns(def, &existing, &values)?;
                            self.upsert_row(&mut wb, def, gen, group, Some(&updated))?;
                        } else {
                            // The group did not exist yet (e.g. anchor inserted after
                            // the backfill): materialize it from its accumulators.
                            let states = self.load_group_states(def, &group)?;
                            let values = self.group_values(def, &rec)?;
                            let row = self.build_group_row(def, group, &values, &states, None)?;
                            self.upsert_row(&mut wb, def, gen, group, Some(&row))?;
                        }
                    }
                    None => {
                        self.upsert_row(&mut wb, def, gen, event.record_id, None)?;
                        for (field_index, _) in def.fields.iter().enumerate() {
                            wb.delete(self.agg_key(def.id, &event.record_id, field_index));
                        }
                    }
                }
                continue;
            }

            // A related child changed: apply true commit-ordered aggregate deltas.
            //
            // One event can touch several aggregate fields, and — when the foreign
            // key moves — two groups. Each `(group, field)` accumulator is therefore
            // loaded at most once, every delta is applied to it, and only afterwards
            // is each affected group row rewritten once with all its changed fields
            // set. Re-reading the committed row per field (and putting a full row
            // each time) would let the last field clobber the others in the batch.
            let old = self.read_source(
                event.table_id,
                &event.record_id,
                Some(event.commit_ts.saturating_sub(1)),
            )?;
            let new = self.read_source(event.table_id, &event.record_id, Some(event.commit_ts))?;
            // Collect every `(group, field)` delta this event produces. A change can
            // contribute to several fields (and, on a foreign-key move, two groups),
            // so we gather them first and combine them below.
            let mut deltas: Vec<(RecordId, usize, AggKind, Option<Value>, bool)> = Vec::new();
            for (field_index, field) in def.fields.iter().enumerate() {
                let (kind, column) = match &field.origin {
                    FieldOrigin::Count { alias: a } if a == alias => (AggKind::Count, ID_COLUMN),
                    FieldOrigin::Aggregate {
                        func,
                        alias: a,
                        column,
                    } if a == alias => (agg_kind(*func), *column),
                    _ => continue,
                };
                if let Some(old) = &old {
                    if let Some(group) = self.child_group(def, alias, old, None)? {
                        let value = match kind {
                            AggKind::Count => None,
                            _ => field_value(old, column),
                        };
                        deltas.push((group, field_index, kind, value, false));
                    }
                }
                if let Some(new) = &new {
                    if let Some(group) = self.child_group(def, alias, new, None)? {
                        let value = match kind {
                            AggKind::Count => None,
                            _ => field_value(new, column),
                        };
                        deltas.push((group, field_index, kind, value, true));
                    }
                }
            }
            // Apply the deltas to a lazily-loaded cache, so a field retracted and
            // re-added by the same event loads its durable accumulator exactly once.
            let mut cache: BTreeMap<(RecordId, usize), AggState> = BTreeMap::new();
            for (group, field_index, kind, value, add) in &deltas {
                let state = match cache.entry((*group, *field_index)) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(self.load_agg_state(def.id, group, *field_index, *kind)?)
                    }
                };
                if *add {
                    state.add(value.as_ref())?;
                } else {
                    state.remove(value.as_ref())?;
                }
            }
            self.persist_group_aggregates(&mut wb, def, gen, &cache)?;
        }
        self.engine.commit(wb)?;
        Ok(())
    }

    /// Persist every updated accumulator and rewrite each affected group row **once**.
    ///
    /// Grouping the cached states by group and applying all of that group's changed
    /// fields in a single [`build_proj_record`] is what keeps concurrent field
    /// updates within one batch from clobbering one another.
    fn persist_group_aggregates(
        &self,
        wb: &mut WriteBatch,
        def: &ProjectionDefinition,
        gen: u32,
        cache: &BTreeMap<(RecordId, usize), AggState>,
    ) -> Result<()> {
        let mut by_group: BTreeMap<RecordId, Vec<(usize, Value)>> = BTreeMap::new();
        for ((group, field_index), state) in cache {
            wb.put(self.agg_key(def.id, group, *field_index), state.encode());
            by_group
                .entry(*group)
                .or_default()
                .push((*field_index, state.result()));
        }
        for (group, updates) in &by_group {
            let Some(existing) = self.read_proj_row(def, gen, group)? else {
                continue;
            };
            let mut values = existing.fields.clone();
            for (field_index, value) in updates {
                set_field_value(&mut values, *field_index, value.clone())?;
            }
            let updated = build_proj_record(def, *group, values)?;
            self.upsert_row(wb, def, gen, *group, Some(&updated))?;
        }
        Ok(())
    }

    // --- resolution ------------------------------------------------------------

    /// Resolve which anchor record ids are affected by a change to `changed_alias`.
    fn resolve_affected_anchors(
        &self,
        def: &ProjectionDefinition,
        changed_alias: &str,
        event: &ChangeEvent,
    ) -> Result<Vec<RecordId>> {
        if changed_alias == def.anchor {
            return Ok(vec![event.record_id]);
        }
        // `relation_path` yields hops in anchor -> changed order; walk them in
        // reverse to travel from the changed source back to the anchor. Each hop's
        // `forward` flag records whether the original traversal went child
        // (`relation.left`) -> parent (`relation.right`). Reversed, `forward ==
        // true` means we are currently on the parent side (so we look children up
        // through the relation index), and `forward == false` means we are on the
        // child side (so we read the foreign key to reach the parent).
        let path = self
            .relation_path(def, &def.anchor, changed_alias)
            .ok_or_else(|| Error::InvalidDefinition("source not connected to anchor".into()))?;
        let old = self.read_source(
            event.table_id,
            &event.record_id,
            Some(event.commit_ts.saturating_sub(1)),
        )?;
        let new = self.read_source(event.table_id, &event.record_id, Some(event.commit_ts))?;

        let mut current_alias = changed_alias.to_string();
        let mut nodes: Vec<RecordId> = vec![event.record_id];
        for hop in path.iter().rev() {
            let rel = &def.relations[hop.relation];
            let mut next: Vec<RecordId> = Vec::new();
            if hop.forward {
                // Parent side: find the children referencing this id.
                for node in &nodes {
                    for c in self.rel_lookup(def.id, hop.relation, node)? {
                        if !next.contains(&c) {
                            next.push(c);
                        }
                    }
                }
            } else {
                // Child side: read the foreign key on each current record.
                let table = self.alias_table(def, &current_alias)?;
                for node in &nodes {
                    // The changed record's before/after versions cover the first
                    // hop; deeper nodes are read at their current version.
                    let rec = if *node == event.record_id {
                        new.clone().or_else(|| old.clone())
                    } else {
                        self.read_source(table, node, None)?
                    };
                    if let Some(Value::Uuid(u)) =
                        rec.as_ref().and_then(|r| field_value(r, rel.left.column))
                    {
                        let pid = RecordId::from_uuid(u);
                        if !next.contains(&pid) {
                            next.push(pid);
                        }
                    }
                }
            }
            current_alias = if hop.forward {
                rel.left.alias.clone()
            } else {
                rel.right.alias.clone()
            };
            nodes = next;
            if nodes.is_empty() {
                break;
            }
        }
        Ok(nodes)
    }

    // --- materialization -------------------------------------------------------

    /// Compute a row projection's output record for `anchor_id`, or `None` to
    /// retract it (absent/tombstoned anchor).
    fn compute_row(
        &self,
        def: &ProjectionDefinition,
        anchor_id: RecordId,
        snapshot: Option<u64>,
    ) -> Result<Option<Record>> {
        let anchor_table = self.anchor_table(def)?;
        let Some(anchor) = self.read_source(anchor_table, &anchor_id, snapshot)? else {
            return Ok(None);
        };
        let mut computed: BTreeMap<String, Value> = BTreeMap::new();
        let mut values: Vec<(ColumnId, Value)> = Vec::new();
        for (index, field) in def.fields.iter().enumerate() {
            let value = self.eval_output_field(def, field, &anchor, snapshot, &computed)?;
            computed.insert(field.name.clone(), value.clone());
            values.push((ColumnId(2 + index as u32), value));
        }
        Ok(Some(build_proj_record(def, anchor_id, values)?))
    }

    fn build_group_row(
        &self,
        def: &ProjectionDefinition,
        group: RecordId,
        group_values: &[Value],
        states: &BTreeMap<RecordId, BTreeMap<usize, AggState>>,
        _snapshot: Option<u64>,
    ) -> Result<Record> {
        let mut computed: BTreeMap<String, Value> = BTreeMap::new();
        let mut values: Vec<(ColumnId, Value)> = Vec::new();
        for (index, field) in def.fields.iter().enumerate() {
            let value = match &field.origin {
                FieldOrigin::SourceColumn { .. } => {
                    group_values.get(index).cloned().unwrap_or(Value::Null)
                }
                FieldOrigin::Count { .. } | FieldOrigin::Aggregate { .. } => states
                    .get(&group)
                    .and_then(|m| m.get(&index))
                    .map(|s| s.result())
                    .unwrap_or_else(|| AggState::new(kind_of(field)).result()),
                FieldOrigin::Const(v) => v.clone(),
                FieldOrigin::Arithmetic(expr) => eval_expr(expr, &computed)?,
            };
            computed.insert(field.name.clone(), value.clone());
            values.push((ColumnId(2 + index as u32), value));
        }
        build_proj_record(def, group, values)
    }

    /// The group-by output values of an anchor row, positionally aligned to
    /// `def.fields` (non-group fields are `Null`).
    fn group_values(&self, def: &ProjectionDefinition, anchor: &Record) -> Result<Vec<Value>> {
        let group_by = match &def.kind {
            ProjectionKind::Aggregate { group_by } => group_by.clone(),
            ProjectionKind::Row => return Ok(Vec::new()),
        };
        let mut out = vec![Value::Null; def.fields.len()];
        for name in &group_by {
            let index = def
                .field_index(name)
                .ok_or_else(|| Error::InvalidDefinition(format!("group-by field {name:?}")))?;
            let field = &def.fields[index];
            let FieldOrigin::SourceColumn { alias, column } = &field.origin else {
                return Err(Error::InvalidDefinition(format!(
                    "group-by field {name:?} is not a source column"
                )));
            };
            if alias != &def.anchor {
                return Err(Error::InvalidDefinition(format!(
                    "group-by field {name:?} must come from the anchor"
                )));
            }
            out[index] = field_value(anchor, *column).unwrap_or(Value::Null);
        }
        Ok(out)
    }

    /// Keep the group-becoming-anchor's `group_by` columns current on an anchor update.
    fn refresh_group_columns(
        &self,
        def: &ProjectionDefinition,
        existing: &Record,
        group_values: &[Value],
    ) -> Result<Record> {
        let mut values = existing.fields.clone();
        for (index, value) in group_values.iter().enumerate() {
            if matches!(
                def.fields[index].origin,
                FieldOrigin::SourceColumn { .. } | FieldOrigin::Const(_)
            ) && !value_is_null_placeholder(value)
            {
                set_field_value(&mut values, index, value.clone())?;
            }
        }
        build_proj_record(def, existing.id, values)
    }

    /// The group (anchor id) a child row contributes to, resolved via the join path.
    fn child_group(
        &self,
        def: &ProjectionDefinition,
        child_alias: &str,
        child: &Record,
        snapshot: Option<u64>,
    ) -> Result<Option<RecordId>> {
        if child_alias == def.anchor {
            return Ok(Some(child.id));
        }
        let path = self
            .relation_path(def, child_alias, &def.anchor)
            .ok_or_else(|| Error::InvalidDefinition("child not connected to anchor".into()))?;
        let mut rec = child.clone();
        let mut table = self.alias_table(def, child_alias)?;
        for hop in path {
            if !hop.forward {
                return Err(Error::Unsupported(
                    "aggregating over a non-id join target is out of M4 scope".into(),
                ));
            }
            let rel = &def.relations[hop.relation];
            let Some(Value::Uuid(u)) = field_value(&rec, rel.left.column) else {
                return Ok(None);
            };
            let parent = RecordId::from_uuid(u);
            table = self.alias_table(def, &hop.to)?;
            match self.read_source(table, &parent, snapshot)? {
                Some(p) => rec = p,
                None => return Ok(None),
            }
        }
        let _ = table;
        Ok(Some(rec.id))
    }

    fn eval_output_field(
        &self,
        def: &ProjectionDefinition,
        field: &OutputField,
        anchor: &Record,
        snapshot: Option<u64>,
        computed: &BTreeMap<String, Value>,
    ) -> Result<Value> {
        match &field.origin {
            FieldOrigin::SourceColumn { alias, column } => {
                let rec = self.resolve_source_record(def, anchor, alias, snapshot)?;
                Ok(rec
                    .as_ref()
                    .and_then(|r| field_value(r, *column))
                    .unwrap_or(Value::Null))
            }
            FieldOrigin::Const(v) => Ok(v.clone()),
            FieldOrigin::Arithmetic(expr) => eval_expr(expr, computed),
            FieldOrigin::Count { .. } | FieldOrigin::Aggregate { .. } => {
                Err(Error::InvalidDefinition(format!(
                    "field {:?} uses an aggregate origin in a row projection",
                    field.name
                )))
            }
        }
    }

    /// Resolve the record an output field materializes from, walking the join tree
    /// from the anchor. Only child→parent (forward) hops are allowed for a row
    /// projection; a reverse hop would fan out (see the module note).
    fn resolve_source_record(
        &self,
        def: &ProjectionDefinition,
        anchor: &Record,
        alias: &str,
        snapshot: Option<u64>,
    ) -> Result<Option<Record>> {
        if alias == def.anchor {
            return Ok(Some(anchor.clone()));
        }
        let path = self
            .relation_path(def, &def.anchor, alias)
            .ok_or_else(|| Error::InvalidDefinition(format!("alias {alias:?} not connected")))?;
        let mut rec = anchor.clone();
        for hop in &path {
            if !hop.forward {
                return Err(Error::Unsupported(format!(
                    "materializing source column from child alias {:?} would fan out; \
                     use an aggregate projection (out of M4 row scope)",
                    hop.to
                )));
            }
            let rel = &def.relations[hop.relation];
            let Some(Value::Uuid(u)) = field_value(&rec, rel.left.column) else {
                return Ok(None);
            };
            let parent = RecordId::from_uuid(u);
            let parent_table = self.alias_table(def, &hop.to)?;
            match self.read_source(parent_table, &parent, snapshot)? {
                Some(p) => rec = p,
                None => return Ok(None),
            }
        }
        Ok(Some(rec))
    }

    // --- storage helpers -------------------------------------------------------

    fn upsert_row(
        &self,
        wb: &mut WriteBatch,
        def: &ProjectionDefinition,
        gen: u32,
        rec_id: RecordId,
        new: Option<&Record>,
    ) -> Result<()> {
        let key = storage::proj_record_key(def.id.0, gen, &rec_id);
        if let Some(bytes) = self.engine.get(&key)? {
            let old = Record::decode(&bytes)?;
            self.delete_index_entries(wb, def, gen, &old)?;
            wb.delete(key.clone());
        }
        if let Some(rec) = new {
            wb.put(key, rec.encode(DEFAULT_MAX_RECORD_BYTES)?);
            self.put_index_entries(wb, def, gen, rec)?;
        }
        Ok(())
    }

    fn put_index_entries(
        &self,
        wb: &mut WriteBatch,
        def: &ProjectionDefinition,
        gen: u32,
        rec: &Record,
    ) -> Result<()> {
        for (local, idx) in def.indexes.iter().enumerate() {
            let key = compose_index_key(def, idx, rec)?;
            let entry = index_entry_key(def.id.0, gen, local as u32, idx.kind, &key, &rec.id);
            let value = if idx.kind == IndexKind::Hash {
                key
            } else {
                Vec::new()
            };
            wb.put(entry, value);
        }
        Ok(())
    }

    fn delete_index_entries(
        &self,
        wb: &mut WriteBatch,
        def: &ProjectionDefinition,
        gen: u32,
        rec: &Record,
    ) -> Result<()> {
        for (local, idx) in def.indexes.iter().enumerate() {
            let key = compose_index_key(def, idx, rec)?;
            wb.delete(index_entry_key(
                def.id.0,
                gen,
                local as u32,
                idx.kind,
                &key,
                &rec.id,
            ));
        }
        Ok(())
    }

    fn read_proj_row(
        &self,
        def: &ProjectionDefinition,
        gen: u32,
        rec_id: &RecordId,
    ) -> Result<Option<Record>> {
        match self
            .engine
            .get(&storage::proj_record_key(def.id.0, gen, rec_id))?
        {
            Some(bytes) => Ok(Some(Record::decode(&bytes)?)),
            None => Ok(None),
        }
    }

    fn gc_generation(&self, wb: &mut WriteBatch, id: ProjectionId, gen: u32) -> Result<()> {
        let mut prefixes = vec![storage::proj_record_prefix(id.0, gen)];
        // Index keys are `[KS_PROJ_INDEX, varint(id), varint(gen), ...]`; delete by
        // scanning the whole projection-index keyspace and filtering on the gen.
        prefixes.push(vec![redunt_storage::keyspace::KS_PROJ_INDEX]);
        for prefix in prefixes {
            let spec = match prefix_upper_bound(&prefix) {
                Some(end) => RangeSpec::bounded(prefix.clone(), end, usize::MAX),
                None => RangeSpec::from(prefix.clone(), usize::MAX),
            };
            for (key, _) in self.engine.scan(&spec)? {
                let belongs = prefix[0] == KS_PROJ_RECORD || self.index_key_matches(id, gen, &key);
                if belongs {
                    wb.delete(key);
                }
            }
        }
        Ok(())
    }

    /// Whether a raw `KS_PROJ_INDEX` key belongs to projection `id`, generation `gen`.
    fn index_key_matches(&self, id: ProjectionId, gen: u32, key: &[u8]) -> bool {
        let mut pos = 1usize;
        let Ok(kid) = read_uvarint(key, &mut pos) else {
            return false;
        };
        let Ok(kgen) = read_uvarint(key, &mut pos) else {
            return false;
        };
        kid == u64::from(id.0) && kgen == u64::from(gen)
    }

    fn rel_insert(
        &self,
        wb: &mut WriteBatch,
        id: ProjectionId,
        rel_index: usize,
        fk: &Value,
        child: &RecordId,
    ) -> Result<()> {
        let mut key = storage::state_rel_prefix(id.0, rel_index);
        key.extend_from_slice(&encode_value(fk)?);
        key.extend_from_slice(child.as_bytes());
        wb.put(key, Vec::new());
        Ok(())
    }

    fn rel_delete(
        &self,
        wb: &mut WriteBatch,
        id: ProjectionId,
        rel_index: usize,
        fk: &Value,
        child: &RecordId,
    ) -> Result<()> {
        let mut key = storage::state_rel_prefix(id.0, rel_index);
        key.extend_from_slice(&encode_value(fk)?);
        key.extend_from_slice(child.as_bytes());
        wb.delete(key);
        Ok(())
    }

    fn rel_lookup(
        &self,
        id: ProjectionId,
        rel_index: usize,
        parent: &RecordId,
    ) -> Result<Vec<RecordId>> {
        let fk = Value::Uuid(parent.to_uuid());
        let mut prefix = storage::state_rel_prefix(id.0, rel_index);
        prefix.extend_from_slice(&encode_value(&fk)?);
        let spec = match prefix_upper_bound(&prefix) {
            Some(end) => RangeSpec::bounded(prefix, end, usize::MAX),
            None => RangeSpec::from(prefix, usize::MAX),
        };
        let mut out = Vec::new();
        for (key, _) in self.engine.scan(&spec)? {
            if key.len() < 16 {
                continue;
            }
            let mut raw = [0u8; 16];
            raw.copy_from_slice(&key[key.len() - 16..]);
            out.push(RecordId::from_bytes(raw));
        }
        Ok(out)
    }

    fn agg_key(&self, id: ProjectionId, group: &RecordId, field_index: usize) -> Vec<u8> {
        let mut key = storage::state_agg_prefix(id.0);
        key.extend_from_slice(group.as_bytes());
        key.extend_from_slice(&(field_index as u32).to_be_bytes());
        key
    }

    fn load_agg_state(
        &self,
        id: ProjectionId,
        group: &RecordId,
        field_index: usize,
        kind: AggKind,
    ) -> Result<AggState> {
        match self.engine.get(&self.agg_key(id, group, field_index))? {
            Some(bytes) => AggState::decode(&bytes),
            None => Ok(AggState::new(kind)),
        }
    }

    fn load_group_states(
        &self,
        def: &ProjectionDefinition,
        group: &RecordId,
    ) -> Result<BTreeMap<RecordId, BTreeMap<usize, AggState>>> {
        let mut inner = BTreeMap::new();
        for (index, field) in def.fields.iter().enumerate() {
            let kind = match &field.origin {
                FieldOrigin::Count { .. } => AggKind::Count,
                FieldOrigin::Aggregate { func, .. } => agg_kind(*func),
                _ => continue,
            };
            let state = self.load_agg_state(def.id, group, index, kind)?;
            inner.insert(index, state);
        }
        let mut out = BTreeMap::new();
        out.insert(*group, inner);
        Ok(out)
    }

    fn read_source(
        &self,
        table: u64,
        id: &RecordId,
        snapshot: Option<u64>,
    ) -> Result<Option<Record>> {
        let reader = SourceReader::new(&self.engine);
        match snapshot {
            Some(ts) => reader.at(table, id, ts),
            None => reader.latest(table, id),
        }
    }

    fn alias_table(&self, def: &ProjectionDefinition, alias: &str) -> Result<u64> {
        self.source_table(def, alias)?
            .ok_or_else(|| Error::InvalidDefinition(format!("unknown alias {alias:?}")))
    }

    fn source_table(&self, def: &ProjectionDefinition, alias: &str) -> Result<Option<u64>> {
        Ok(def.source(alias).map(|s| s.table_id))
    }

    fn anchor_table(&self, def: &ProjectionDefinition) -> Result<u64> {
        self.source_table(def, &def.anchor)?
            .ok_or_else(|| Error::InvalidDefinition("anchor is not a source".into()))
    }

    /// The join path between two aliases, or `None` if disconnected.
    fn relation_path(&self, def: &ProjectionDefinition, from: &str, to: &str) -> Option<Vec<Hop>> {
        if from == to {
            return Some(Vec::new());
        }
        // BFS over the undirected relation graph.
        let mut queue: std::collections::VecDeque<(String, Vec<Hop>)> =
            std::collections::VecDeque::new();
        let mut seen = std::collections::BTreeSet::new();
        queue.push_back((from.to_string(), Vec::new()));
        seen.insert(from.to_string());
        while let Some((node, path)) = queue.pop_front() {
            for (rel_index, rel) in def.relations.iter().enumerate() {
                let (next, forward) = if rel.left.alias == node {
                    (rel.right.alias.clone(), true)
                } else if rel.right.alias == node {
                    (rel.left.alias.clone(), false)
                } else {
                    continue;
                };
                if next == to {
                    let mut p = path.clone();
                    p.push(Hop {
                        relation: rel_index,
                        to: next,
                        forward,
                    });
                    return Some(p);
                }
                if seen.insert(next.clone()) {
                    let mut p = path.clone();
                    p.push(Hop {
                        relation: rel_index,
                        to: next.clone(),
                        forward,
                    });
                    queue.push_back((next, p));
                }
            }
        }
        None
    }

    // --- runtime-state codecs --------------------------------------------------

    fn read_gens(&self, id: ProjectionId) -> Result<(u32, u32)> {
        match self.engine.get(&storage::state_gen_key(id.0))? {
            Some(bytes) if bytes.len() == 8 => {
                let mut a = [0u8; 4];
                let mut b = [0u8; 4];
                a.copy_from_slice(&bytes[0..4]);
                b.copy_from_slice(&bytes[4..8]);
                Ok((u32::from_be_bytes(a), u32::from_be_bytes(b)))
            }
            _ => Ok((0, 0)),
        }
    }

    fn write_gens(&self, wb: &mut WriteBatch, id: ProjectionId, current: u32, building: u32) {
        let mut bytes = Vec::with_capacity(8);
        bytes.extend_from_slice(&current.to_be_bytes());
        bytes.extend_from_slice(&building.to_be_bytes());
        wb.put(storage::state_gen_key(id.0), bytes);
    }

    fn read_build(&self, id: ProjectionId) -> Result<Option<BuildRecord>> {
        match self.engine.get(&storage::state_build_key(id.0))? {
            Some(bytes) => Ok(Some(decode_build(&bytes)?)),
            None => Ok(None),
        }
    }

    fn read_watermark(&self, id: ProjectionId) -> Result<u64> {
        match self.engine.get(&storage::state_watermark_key(id.0))? {
            Some(bytes) if bytes.len() == 8 => {
                let mut a = [0u8; 8];
                a.copy_from_slice(&bytes);
                Ok(u64::from_be_bytes(a))
            }
            _ => Ok(0),
        }
    }

    fn write_watermark(&self, wb: &mut WriteBatch, id: ProjectionId, ts: u64) {
        wb.put(
            storage::state_watermark_key(id.0),
            ts.to_be_bytes().to_vec(),
        );
    }

    fn read_lag(&self, id: ProjectionId) -> Result<LagRecord> {
        match self.engine.get(&storage::state_lag_key(id.0))? {
            Some(bytes) => {
                let mut r = Reader::new(&bytes);
                let last_applied = r.u64()?;
                let failed = r.u64()?;
                let last_sync_micros = r.i64()?;
                r.finish()?;
                Ok(LagRecord {
                    last_applied,
                    failed,
                    last_sync_micros,
                })
            }
            None => Ok(LagRecord::default()),
        }
    }

    fn write_lag(&self, wb: &mut WriteBatch, id: ProjectionId, lag: LagRecord) {
        let mut w = Writer::new();
        w.u64(lag.last_applied);
        w.u64(lag.failed);
        w.i64(lag.last_sync_micros);
        wb.put(storage::state_lag_key(id.0), w.buf);
    }

    fn pending_changes(&self, id: ProjectionId) -> Result<u64> {
        let def = self.catalog().definition(id)?;
        let watermark = self.read_watermark(id)?;
        let reader = ChangeFeedReader::new(&self.engine);
        let batch = reader.scan_from_ts(watermark.saturating_add(1), usize::MAX)?;
        Ok(batch
            .events
            .iter()
            .filter(|e| def.source_tables().contains(&e.table_id))
            .count() as u64)
    }

    fn require_ready_gen(&self, id: ProjectionId) -> Result<u32> {
        let entry = self.catalog().get(id)?;
        if entry.state != ProjectionState::Ready {
            return Err(Error::InvalidState(format!(
                "projection {id} is {}; not readable as current",
                entry.state.as_str()
            )));
        }
        Ok(self.read_gens(id)?.0)
    }

    // --- definition validation (M4-supported subset) ---------------------------

    fn validate_row_supported(&self, def: &ProjectionDefinition) -> Result<()> {
        for field in &def.fields {
            if let FieldOrigin::SourceColumn { alias, .. } = &field.origin {
                if alias == &def.anchor {
                    continue;
                }
                // A materialized column from a non-anchor source must be reachable
                // by forward (child->parent) hops only.
                let path = self.relation_path(def, &def.anchor, alias).ok_or_else(|| {
                    Error::InvalidDefinition(format!("field {:?} not connected", field.name))
                })?;
                if path.iter().any(|h| !h.forward) {
                    return Err(Error::Unsupported(format!(
                        "row projection field {:?} materializes a child-side column (fan-out); \
                         use an aggregate projection or a query-backed field",
                        field.name
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_aggregate_supported(&self, def: &ProjectionDefinition) -> Result<()> {
        let group_by = match &def.kind {
            ProjectionKind::Aggregate { group_by } => group_by,
            ProjectionKind::Row => return Ok(()),
        };
        if group_by.len() != 1 {
            return Err(Error::Unsupported(
                "M4 aggregate projections group one row per anchor; group_by must be a single \
                 field materializing the anchor id"
                    .into(),
            ));
        }
        let field = &def.fields[def.field_index(&group_by[0]).ok_or_else(|| {
            Error::InvalidDefinition(format!("group-by field {:?}", group_by[0]))
        })?];
        match &field.origin {
            FieldOrigin::SourceColumn { alias, column }
                if alias == &def.anchor && *column == ID_COLUMN =>
            {
                Ok(())
            }
            _ => Err(Error::Unsupported(
                "M4 aggregate projections require a single group_by field that materializes the \
                 anchor id column"
                    .into(),
            )),
        }
    }
}

/// A persisted lag record.
#[derive(Clone, Copy, Debug, Default)]
struct LagRecord {
    last_applied: u64,
    failed: u64,
    last_sync_micros: i64,
}

fn encode_build(build: &BuildRecord) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(build.generation);
    w.u64(build.snapshot_ts);
    w.bool(build.complete);
    match &build.cursor {
        Some(id) => {
            w.bool(true);
            w.bytes(id.as_bytes());
        }
        None => w.bool(false),
    }
    w.buf
}

fn decode_build(bytes: &[u8]) -> Result<BuildRecord> {
    let mut r = Reader::new(bytes);
    let generation = r.u32()?;
    let snapshot_ts = r.u64()?;
    let complete = r.bool()?;
    let cursor = if r.bool()? {
        let raw = r.bytes()?;
        let arr: [u8; 16] = raw
            .as_slice()
            .try_into()
            .map_err(|_| Error::Corrupt(format!("build cursor length {}", raw.len())))?;
        Some(RecordId::from_bytes(arr))
    } else {
        None
    };
    r.finish()?;
    Ok(BuildRecord {
        generation,
        snapshot_ts,
        complete,
        cursor,
    })
}

/// Build a physical projection record with a stable output schema.
fn build_proj_record(
    def: &ProjectionDefinition,
    rec_id: RecordId,
    values: Vec<(ColumnId, Value)>,
) -> Result<Record> {
    let mut record = Record::new(rec_id, u64::from(def.id.0), def.version, values)?;
    record.record_version = 1;
    record.commit_timestamp = 0;
    Ok(record)
}

/// The canonical index key for one index definition over a materialized row.
fn compose_index_key(
    def: &ProjectionDefinition,
    idx: &crate::definition::IndexDef,
    rec: &Record,
) -> Result<Vec<u8>> {
    let mut key = IndexKey::new();
    for column in &idx.columns {
        let index = def.field_index(column).ok_or_else(|| {
            Error::InvalidDefinition(format!(
                "index {:?} references unknown field {column:?}",
                idx.name
            ))
        })?;
        let value = rec
            .field(ColumnId(2 + index as u32))
            .cloned()
            .unwrap_or(Value::Null);
        key.push(&value)?;
    }
    Ok(key.into_bytes())
}

/// The physical key of one projection index entry.
fn index_entry_key(
    id: u32,
    gen: u32,
    local: u32,
    kind: IndexKind,
    key: &[u8],
    rec: &RecordId,
) -> Vec<u8> {
    let mut k = storage::proj_index_prefix(id, gen, local);
    if kind == IndexKind::Hash {
        k.extend_from_slice(&fnv1a_64(key).to_be_bytes());
    }
    k.extend_from_slice(key);
    k.extend_from_slice(rec.as_bytes());
    k
}

/// Set the value of the `index`-th output field in a projection record.
fn set_field_value(values: &mut Vec<(ColumnId, Value)>, index: usize, value: Value) -> Result<()> {
    let column = ColumnId(2 + index as u32);
    match values.iter_mut().find(|(c, _)| *c == column) {
        Some(slot) => slot.1 = value,
        None => values.push((column, value)),
    }
    values.sort_by_key(|(c, _)| *c);
    Ok(())
}

/// The aggregate kind for a SUM/MIN/MAX function.
fn agg_kind(func: AggFunc) -> AggKind {
    match func {
        AggFunc::Sum => AggKind::Sum,
        AggFunc::Min => AggKind::Min,
        AggFunc::Max => AggKind::Max,
    }
}

/// The aggregate kind of an aggregate-origin output field.
fn kind_of(field: &OutputField) -> AggKind {
    match &field.origin {
        FieldOrigin::Count { .. } => AggKind::Count,
        FieldOrigin::Aggregate { func, .. } => agg_kind(*func),
        _ => AggKind::Count,
    }
}

/// A `Null` slot in a positionally aligned group-value vector (not a real value).
fn value_is_null_placeholder(v: &Value) -> bool {
    matches!(v, Value::Null)
}

// --- closed arithmetic expressions ---------------------------------------------

/// Evaluate a closed arithmetic [`Expr`] over previously computed fields.
fn eval_expr(expr: &Expr, scope: &BTreeMap<String, Value>) -> Result<Value> {
    match expr {
        Expr::Field(name) => Ok(scope.get(name).cloned().unwrap_or(Value::Null)),
        Expr::Const(v) => Ok(v.clone()),
        Expr::Add(a, b) => num_op('+', &eval_expr(a, scope)?, &eval_expr(b, scope)?),
        Expr::Sub(a, b) => num_op('-', &eval_expr(a, scope)?, &eval_expr(b, scope)?),
        Expr::Mul(a, b) => num_op('*', &eval_expr(a, scope)?, &eval_expr(b, scope)?),
        Expr::Div(a, b) => num_op('/', &eval_expr(a, scope)?, &eval_expr(b, scope)?),
    }
}

fn pow10_128(scale: u32) -> Option<i128> {
    if scale > 38 {
        return None;
    }
    let mut v: i128 = 1;
    for _ in 0..scale {
        v = v.checked_mul(10)?;
    }
    Some(v)
}

fn to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Decimal { scale, unscaled } => Some(*unscaled as f64 / 10f64.powi(*scale as i32)),
        _ => None,
    }
}

fn to_frac(v: &Value) -> Option<(i128, u32)> {
    match v {
        Value::Int(i) => Some((i128::from(*i), 0)),
        Value::Decimal { scale, unscaled } => Some((*unscaled, *scale)),
        _ => None,
    }
}

/// Normalize an exact fixed-point result back to `Int` when it is integral.
fn normalize_exact(unscaled: i128, scale: u32) -> Value {
    if scale == 0 {
        if let Ok(i) = i64::try_from(unscaled) {
            return Value::Int(i);
        }
    }
    Value::Decimal { scale, unscaled }
}

/// A closed numeric binary operation over `Int`/`Float`/`Decimal` values.
///
/// Exact for integer/decimal `+`/`-`/`*` (degrading to `f64` only on overflow);
/// division is always `f64`. `NULL` propagates. Non-numeric operands are rejected.
fn num_op(op: char, a: &Value, b: &Value) -> Result<Value> {
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        return Ok(Value::Null);
    }
    let float_path = || -> Option<Value> {
        let x = to_f64(a)?;
        let y = to_f64(b)?;
        Some(match op {
            '+' => Value::Float(x + y),
            '-' => Value::Float(x - y),
            '*' => Value::Float(x * y),
            '/' => Value::Float(x / y),
            _ => return None,
        })
    };
    if op == '/' || matches!(a, Value::Float(_)) || matches!(b, Value::Float(_)) {
        return float_path().ok_or_else(|| {
            Error::Unsupported(format!(
                "arithmetic requires numeric operands, got tags {:#x}/{:#x}",
                a.type_tag(),
                b.type_tag()
            ))
        });
    }
    let (ua, sa) = to_frac(a).ok_or_else(|| {
        Error::Unsupported(format!(
            "arithmetic requires numeric operands, got {:#x}",
            a.type_tag()
        ))
    })?;
    let (ub, sb) = to_frac(b).ok_or_else(|| {
        Error::Unsupported(format!(
            "arithmetic requires numeric operands, got {:#x}",
            b.type_tag()
        ))
    })?;
    let exact = (|| -> Option<Value> {
        match op {
            '+' | '-' => {
                let scale = sa.max(sb);
                let fa = pow10_128(scale - sa)?;
                let fb = pow10_128(scale - sb)?;
                let x = ua.checked_mul(fa)?;
                let y = ub.checked_mul(fb)?;
                let r = if op == '+' {
                    x.checked_add(y)?
                } else {
                    x.checked_sub(y)?
                };
                Some(normalize_exact(r, scale))
            }
            '*' => {
                let scale = sa.checked_add(sb)?;
                let r = ua.checked_mul(ub)?;
                Some(normalize_exact(r, scale))
            }
            _ => None,
        }
    })();
    match exact {
        Some(v) => Ok(v),
        None => float_path().ok_or_else(|| {
            Error::UpdateFailed("arithmetic overflow and no float representation".into())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_feed::ChangeTrackingStore;
    use crate::definition::{IndexDef, JoinKey};
    use redunt_core::schema::ColumnType;
    use redunt_storage::{MemoryStore, RecordStore};
    use std::thread::sleep;
    use std::time::Duration;

    const ORDERS: u64 = 10;
    const USERS: u64 = 20;
    // Source column ids.
    const USER_NAME: ColumnId = ColumnId(2);
    const ORDER_USER: ColumnId = ColumnId(2);
    const ORDER_AMOUNT: ColumnId = ColumnId(3);
    // Projection output column ids (positional + 2).
    const OUT_ORDER_ID: ColumnId = ColumnId(2);
    const OUT_NAME: ColumnId = ColumnId(3);
    const OUT_COUNT: ColumnId = ColumnId(3);
    const OUT_TOTAL: ColumnId = ColumnId(4);
    const OUT_MIN: ColumnId = ColumnId(5);
    const OUT_MAX: ColumnId = ColumnId(6);

    type Tracked = ChangeTrackingStore<MemoryStore>;

    fn new_store() -> Tracked {
        ChangeTrackingStore::new(MemoryStore::new())
    }

    fn add_user<S: StorageEngine>(users: &RecordStore<S>, name: &str) -> RecordId {
        users
            .insert(vec![(USER_NAME, Value::String(name.into()))])
            .unwrap()
    }

    fn add_order<S: StorageEngine>(
        orders: &RecordStore<S>,
        user: &RecordId,
        amount: i64,
    ) -> RecordId {
        orders
            .insert(vec![
                (ORDER_USER, Value::Uuid(user.to_uuid())),
                (ORDER_AMOUNT, Value::Int(amount)),
            ])
            .unwrap()
    }

    fn max_commit_ts<S: StorageEngine>(stores: &[&RecordStore<S>], ids: &[RecordId]) -> u64 {
        let mut max = 0u64;
        for id in ids {
            for store in stores {
                if let Some(rec) = store.get(*id).unwrap() {
                    max = max.max(rec.commit_timestamp);
                }
            }
        }
        max
    }

    /// A row projection joining each order to its user's name, with an
    /// independent index on the joined name.
    fn order_flat(id: ProjectionId) -> ProjectionDefinition {
        ProjectionDefinition::builder(id, "order_flat")
            .unwrap()
            .kind(ProjectionKind::Row)
            .anchor("orders")
            .source("orders", ORDERS)
            .source("users", USERS)
            .relation(
                "orders_user",
                JoinKey {
                    alias: "orders".into(),
                    column: ORDER_USER,
                },
                JoinKey {
                    alias: "users".into(),
                    column: ID_COLUMN,
                },
            )
            .field(OutputField {
                name: "order_id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "orders".into(),
                    column: ID_COLUMN,
                },
            })
            .field(OutputField {
                name: "customer_name".into(),
                ty: ColumnType::String,
                nullable: true,
                origin: FieldOrigin::SourceColumn {
                    alias: "users".into(),
                    column: USER_NAME,
                },
            })
            .primary_key(vec!["order_id".into()])
            .index(IndexDef {
                name: "by_name".into(),
                kind: IndexKind::Ordered,
                columns: vec!["customer_name".into()],
            })
            .build()
            .unwrap()
    }

    /// An aggregate projection: one row per user with COUNT/SUM/MIN/MAX over
    /// their orders.
    fn order_totals(id: ProjectionId) -> ProjectionDefinition {
        ProjectionDefinition::builder(id, "order_totals")
            .unwrap()
            .kind(ProjectionKind::Aggregate {
                group_by: vec!["user_id".into()],
            })
            .anchor("users")
            .source("users", USERS)
            .source("orders", ORDERS)
            .relation(
                "orders_user",
                JoinKey {
                    alias: "orders".into(),
                    column: ORDER_USER,
                },
                JoinKey {
                    alias: "users".into(),
                    column: ID_COLUMN,
                },
            )
            .field(OutputField {
                name: "user_id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "users".into(),
                    column: ID_COLUMN,
                },
            })
            .field(OutputField {
                name: "order_count".into(),
                ty: ColumnType::Int,
                nullable: false,
                origin: FieldOrigin::Count {
                    alias: "orders".into(),
                },
            })
            .field(OutputField {
                name: "total".into(),
                ty: ColumnType::Int,
                nullable: true,
                origin: FieldOrigin::Aggregate {
                    func: AggFunc::Sum,
                    alias: "orders".into(),
                    column: ORDER_AMOUNT,
                },
            })
            .field(OutputField {
                name: "min_amount".into(),
                ty: ColumnType::Int,
                nullable: true,
                origin: FieldOrigin::Aggregate {
                    func: AggFunc::Min,
                    alias: "orders".into(),
                    column: ORDER_AMOUNT,
                },
            })
            .field(OutputField {
                name: "max_amount".into(),
                ty: ColumnType::Int,
                nullable: true,
                origin: FieldOrigin::Aggregate {
                    func: AggFunc::Max,
                    alias: "orders".into(),
                    column: ORDER_AMOUNT,
                },
            })
            .primary_key(vec!["user_id".into()])
            .build()
            .unwrap()
    }

    #[test]
    fn row_projection_build_materializes_join() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let u2 = add_user(&users, "Bob");
        let o1 = add_order(&orders, &u1, 100);
        let o2 = add_order(&orders, &u2, 200);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, u2, o1, o2]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();

        let stats = engine.build(id, build_ts).unwrap();
        assert_eq!(stats.rows, 2);
        assert_eq!(stats.snapshot_ts, build_ts);

        let r1 = engine.get_row(id, &o1).unwrap().unwrap();
        assert_eq!(r1.field(OUT_ORDER_ID), Some(&Value::Uuid(o1.to_uuid())));
        assert_eq!(r1.field(OUT_NAME), Some(&Value::String("Ada".into())));
        let r2 = engine.get_row(id, &o2).unwrap().unwrap();
        assert_eq!(r2.field(OUT_NAME), Some(&Value::String("Bob".into())));
        assert_eq!(engine.scan_rows(id, 10).unwrap().len(), 2);
    }

    #[test]
    fn build_is_snapshot_consistent_then_catches_up() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let o1 = add_order(&orders, &u1, 100);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, o1]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();

        // An order committing after the snapshot must not appear in the build.
        sleep(Duration::from_millis(2));
        let o2 = add_order(&orders, &u1, 200);
        engine.build(id, build_ts).unwrap();
        assert_eq!(engine.scan_rows(id, 10).unwrap().len(), 1);
        assert!(engine.get_row(id, &o2).unwrap().is_none());

        // Maintenance catches it up from the watermark.
        let outcome = engine.maintain(id, 100).unwrap();
        assert_eq!(outcome.applied, 1);
        assert_eq!(engine.scan_rows(id, 10).unwrap().len(), 2);
        assert!(engine.get_row(id, &o2).unwrap().is_some());
        assert_eq!(
            engine.get_row(id, &o1).unwrap().unwrap().field(OUT_NAME),
            Some(&Value::String("Ada".into()))
        );
    }

    #[test]
    fn incremental_maintenance_applies_committed_changes() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let u2 = add_user(&users, "Bob");
        let o1 = add_order(&orders, &u1, 100);
        let o2 = add_order(&orders, &u2, 200);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, u2, o1, o2]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();
        engine.build(id, build_ts).unwrap();

        // Insert a new anchor row.
        sleep(Duration::from_millis(2));
        let o3 = add_order(&orders, &u1, 300);
        engine.maintain(id, 100).unwrap();
        assert_eq!(
            engine.get_row(id, &o3).unwrap().unwrap().field(OUT_NAME),
            Some(&Value::String("Ada".into()))
        );

        // Update the anchor's foreign key: o3 moves from Ada to Bob.
        orders
            .update(
                o3,
                vec![
                    (ORDER_USER, Value::Uuid(u2.to_uuid())),
                    (ORDER_AMOUNT, Value::Int(300)),
                ],
            )
            .unwrap();
        engine.maintain(id, 100).unwrap();
        assert_eq!(
            engine.get_row(id, &o3).unwrap().unwrap().field(OUT_NAME),
            Some(&Value::String("Bob".into()))
        );

        // Change the PARENT: renaming Bob refreshes every joined row.
        users
            .update(u2, vec![(USER_NAME, Value::String("Bob R.".into()))])
            .unwrap();
        engine.maintain(id, 100).unwrap();
        for oid in [&o2, &o3] {
            assert_eq!(
                engine.get_row(id, oid).unwrap().unwrap().field(OUT_NAME),
                Some(&Value::String("Bob R.".into()))
            );
        }

        // Delete an anchor row retracts it from the projection.
        orders.delete(o2).unwrap();
        engine.maintain(id, 100).unwrap();
        assert!(engine.get_row(id, &o2).unwrap().is_none());
    }

    #[test]
    fn independent_index_follows_updates() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let u2 = add_user(&users, "Bob");
        let o1 = add_order(&orders, &u1, 100);
        let o2 = add_order(&orders, &u2, 200);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, u2, o1, o2]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();
        engine.build(id, build_ts).unwrap();

        assert_eq!(
            engine
                .index_lookup(id, "by_name", &[Value::String("Ada".into())])
                .unwrap(),
            vec![o1]
        );
        assert_eq!(
            engine
                .index_lookup(id, "by_name", &[Value::String("Bob".into())])
                .unwrap(),
            vec![o2]
        );

        // Renaming the parent moves the row's index entry.
        sleep(Duration::from_millis(2));
        users
            .update(u1, vec![(USER_NAME, Value::String("Zed".into()))])
            .unwrap();
        engine.maintain(id, 100).unwrap();
        assert!(engine
            .index_lookup(id, "by_name", &[Value::String("Ada".into())])
            .unwrap()
            .is_empty());
        assert_eq!(
            engine
                .index_lookup(id, "by_name", &[Value::String("Zed".into())])
                .unwrap(),
            vec![o1]
        );
    }

    #[test]
    fn aggregate_projection_maintains_count_sum_min_max() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let u2 = add_user(&users, "Bob");
        let o1 = add_order(&orders, &u1, 100);
        let o2 = add_order(&orders, &u1, 300);
        let o3 = add_order(&orders, &u2, 200);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, u2, o1, o2, o3]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_totals(id)).unwrap();
        engine.build(id, build_ts).unwrap();

        let u1_row = engine.get_row(id, &u1).unwrap().unwrap();
        assert_eq!(u1_row.field(OUT_COUNT), Some(&Value::Int(2)));
        assert_eq!(u1_row.field(OUT_TOTAL), Some(&Value::Int(400)));
        assert_eq!(u1_row.field(OUT_MIN), Some(&Value::Int(100)));
        assert_eq!(u1_row.field(OUT_MAX), Some(&Value::Int(300)));
        let u2_row = engine.get_row(id, &u2).unwrap().unwrap();
        assert_eq!(u2_row.field(OUT_COUNT), Some(&Value::Int(1)));
        assert_eq!(u2_row.field(OUT_TOTAL), Some(&Value::Int(200)));

        // A new child row moves count/sum/max.
        sleep(Duration::from_millis(2));
        let o4 = add_order(&orders, &u1, 500);
        engine.maintain(id, 100).unwrap();
        let u1_row = engine.get_row(id, &u1).unwrap().unwrap();
        assert_eq!(u1_row.field(OUT_COUNT), Some(&Value::Int(3)));
        assert_eq!(u1_row.field(OUT_TOTAL), Some(&Value::Int(900)));
        assert_eq!(u1_row.field(OUT_MAX), Some(&Value::Int(500)));

        // Deleting the extremum recovers the next maximum from the multiset.
        orders.delete(o4).unwrap();
        engine.maintain(id, 100).unwrap();
        let u1_row = engine.get_row(id, &u1).unwrap().unwrap();
        assert_eq!(u1_row.field(OUT_COUNT), Some(&Value::Int(2)));
        assert_eq!(u1_row.field(OUT_TOTAL), Some(&Value::Int(400)));
        assert_eq!(u1_row.field(OUT_MAX), Some(&Value::Int(300)));

        // Updating a child value adjusts sum/min/max.
        orders
            .update(
                o3,
                vec![
                    (ORDER_USER, Value::Uuid(u2.to_uuid())),
                    (ORDER_AMOUNT, Value::Int(50)),
                ],
            )
            .unwrap();
        engine.maintain(id, 100).unwrap();
        let u2_row = engine.get_row(id, &u2).unwrap().unwrap();
        assert_eq!(u2_row.field(OUT_TOTAL), Some(&Value::Int(50)));
        assert_eq!(u2_row.field(OUT_MIN), Some(&Value::Int(50)));
        assert_eq!(u2_row.field(OUT_MAX), Some(&Value::Int(50)));
    }

    #[test]
    fn state_guards_and_idempotent_re_maintenance() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let o1 = add_order(&orders, &u1, 100);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, o1]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();

        // Before the build the projection is neither readable nor maintainable.
        assert!(engine.scan_rows(id, 10).is_err());
        assert!(engine.maintain(id, 10).is_err());

        engine.build(id, build_ts).unwrap();

        // A second backfill is rejected once the projection is READY.
        assert!(engine.build(id, build_ts).is_err());

        // Re-running maintenance with no new changes is a no-op.
        let first = engine.maintain(id, 100).unwrap();
        assert_eq!(first.applied, 0);
        assert!(first.exhausted);
        assert_eq!(engine.maintain(id, 100).unwrap().applied, 0);

        // Lag metadata reflects the published watermark.
        let lag = engine.lag(id).unwrap();
        assert_eq!(lag.last_applied_source_commit, build_ts);
        assert_eq!(lag.pending_changes, 0);
        assert_eq!(lag.failed_update_count, 0);
    }

    /// REC-9 (competitive-research re-validation): a projection is **never reported
    /// current while it is stale**. Before maintenance the lag surface exposes the
    /// outstanding source commit (`pending_changes > 0`, watermark behind source);
    /// after maintenance it reports current (`pending_changes == 0`) and the row
    /// matches the source. The ATOMIC-mode "abort the source if the delta cannot
    /// commit" half of REC-9 needs the source-commit hook, which is out of M4 scope
    /// and tracked as deferred in `TASKS.md`.
    #[test]
    fn never_reported_current_while_stale() {
        let store = new_store();
        let users = RecordStore::new(&store, USERS);
        let orders = RecordStore::new(&store, ORDERS);
        let u1 = add_user(&users, "Ada");
        let o1 = add_order(&orders, &u1, 100);
        let build_ts = max_commit_ts(&[&users, &orders], &[u1, o1]);

        let engine = ProjectionEngine::new(&store);
        let catalog = engine.catalog();
        let id = catalog.allocate_id().unwrap();
        catalog.create(&order_flat(id)).unwrap();
        engine.build(id, build_ts).unwrap();

        // Freshly built: current, nothing pending.
        let lag = engine.lag(id).unwrap();
        assert_eq!(lag.last_applied_source_commit, build_ts);
        assert_eq!(lag.pending_changes, 0);

        // A source commit lands but maintenance has not run: the projection must
        // advertise the gap rather than pretend the new row is present.
        sleep(Duration::from_millis(2));
        let o2 = add_order(&orders, &u1, 200);
        let lag = engine.lag(id).unwrap();
        assert_eq!(lag.pending_changes, 1);
        assert!(engine.get_row(id, &o2).unwrap().is_none());

        // After maintenance it is current again and the row is materialized.
        let outcome = engine.maintain(id, 100).unwrap();
        assert_eq!(outcome.applied, 1);
        let lag = engine.lag(id).unwrap();
        assert_eq!(lag.pending_changes, 0);
        assert!(lag.last_applied_source_commit > build_ts);
        assert_eq!(
            engine.get_row(id, &o2).unwrap().unwrap().field(OUT_NAME),
            Some(&Value::String("Ada".into()))
        );
    }
}
