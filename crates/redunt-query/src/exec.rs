//! The flat execution pipeline and its bounded candidate streams (`query-execution.md` QE-1).
//!
//! [`Executor::execute`] runs one [`QuerySpec`] end to end:
//!
//! ```text
//! [ choose plan ] -> [ candidate stream ] -> [ residual filter ]
//!     -> [ keyset bound ] -> [ project ] -> [ limit ] -> page + cursor
//! ```
//!
//! Two execution modes keep the result correct and, in the common case, bounded:
//!
//! 1. **Ordered stream.** When the chosen plan already yields rows in the
//!    requested order ([`Plan::satisfies_sort`]) — an equality seek, an ordered
//!    scan, or a sort the index provides — the candidate stream *is* the effective
//!    sort. A matching row seen later can never sort before one already returned,
//!    so the keyset bound is exact and the scan stops one row past the page
//!    (`query-execution.md` §2, §3.1). Memory is `O(page)`.
//! 2. **Blocking sort.** When no access path provides the requested order, the
//!    rows are buffered and sorted by `(sort keys, id)` before the keyset bound is
//!    applied — the "non-index-ordered sort still needs a buffer" case
//!    (`query-execution.md` QE-3). Memory is bounded by the scan ceiling
//!    ([`QueryLimits::max_rows_scanned`](crate::QueryLimits::max_rows_scanned));
//!    the executor never silently returns a
//!    wrongly ordered page.
//!
//! In both modes every scan walks in fixed-size batches (the [`RowReader`] cursor
//! for records, key-range batches for indexes), resuming strictly after the last
//! key seen, so peak memory is `O(page)` on the indexed paths
//! (`PLAN.md` §5.3D, Exp.5 R2).

use std::cmp::Ordering;

use redunt_core::codec::write_uvarint;
use redunt_core::record::Record;
use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::{RecordId, Value};
use redunt_index::{encode_value, fnv1a_64, IndexKey};
use redunt_storage::keyspace::{prefix_upper_bound, KS_INDEX};
use redunt_storage::{RangeSpec, StorageEngine};

use crate::cursor::KeysetCursor;
use crate::error::{Error, Result};
use crate::plan::{plan, IndexDescriptor, Plan};
use crate::predicate::{compare_positions, field_of, keyset_after, Predicate, SortKey};
use crate::row::RowReader;
use crate::{project, QueryPage, QueryRow, QuerySpec, UNPINNED};

/// Candidate entries fetched from the substrate per batch. Fixed (not derived from
/// the page size) so a scan never buffers more than a constant number of records.
const SCAN_BATCH: usize = 256;

/// Executes [`QuerySpec`]s against one [`StorageEngine`] using a fixed set of
/// declared indexes for planning.
pub struct Executor<'a, S: StorageEngine> {
    engine: &'a S,
    indexes: Vec<IndexDescriptor>,
}

impl<'a, S: StorageEngine> Executor<'a, S> {
    /// An executor with no declared indexes (every filter is a residual full scan).
    pub fn new(engine: &'a S) -> Self {
        Executor {
            engine,
            indexes: Vec::new(),
        }
    }

    /// An executor that may use the given declared indexes during planning.
    pub fn with_indexes(engine: &'a S, indexes: Vec<IndexDescriptor>) -> Self {
        Executor { engine, indexes }
    }

    /// The declared indexes this executor plans against.
    pub fn indexes(&self) -> &[IndexDescriptor] {
        &self.indexes
    }

    /// The access path the heuristic planner would choose for `spec`.
    pub fn explain(&self, spec: &QuerySpec) -> Plan {
        plan(spec, &self.indexes)
    }

    /// Execute `spec`, returning one page and a resumable cursor.
    pub fn execute(&self, spec: &QuerySpec) -> Result<QueryPage> {
        // 1. Resolve the snapshot and keyset position. A cursor always carries the
        //    snapshot, so successive pages stay mutually consistent.
        let (snapshot, keyset) = match &spec.cursor {
            Some(bytes) => {
                let c = KeysetCursor::decode(bytes)?;
                let snap = (c.snapshot_ts != UNPINNED).then_some(c.snapshot_ts);
                (snap, Some((c.last, c.last_id)))
            }
            None => (spec.snapshot_ts.filter(|t| *t != UNPINNED), None),
        };

        // 2. Choose the access path and its effective (output) order.
        let chosen = plan(spec, &self.indexes);
        let effective_sort: Vec<SortKey> = if spec.sort.is_empty() {
            chosen
                .provided_order()
                .unwrap_or_else(|| vec![SortKey::asc(ID_COLUMN)])
        } else {
            spec.sort.clone()
        };
        // The stream is already in order only when the chosen path provides it;
        // otherwise the pipeline buffers and sorts (see the module doc).
        let ordered_stream = chosen.satisfies_sort(&effective_sort);

        // 3. Clamp the page size to the resource ceiling.
        let requested = spec.limit.unwrap_or(spec.limits.max_page_size);
        let page_size = requested.min(spec.limits.max_page_size);
        if page_size == 0 {
            return Ok(QueryPage {
                rows: Vec::new(),
                next_cursor: None,
                scanned: 0,
                snapshot_ts: snapshot.unwrap_or(UNPINNED),
            });
        }

        let mut pipeline = Pipeline {
            predicate: spec.predicate.clone(),
            keyset,
            sort: effective_sort,
            columns: spec.columns.clone(),
            page_size,
            max_scanned: spec.limits.max_rows_scanned,
            scanned: 0,
            ordered_stream,
            rows: Vec::with_capacity(page_size.min(1024)),
            has_more: false,
        };

        // 4. Stream candidates in order, stopping as soon as the page is full and
        //    one extra match proves a next page exists.
        match &chosen {
            Plan::FullScan => self.stream_full_scan(spec.table_id, snapshot, &mut pipeline)?,
            index_plan => self.stream_index(spec.table_id, index_plan, snapshot, &mut pipeline)?,
        }

        pipeline.into_page(snapshot)
    }

    /// Stream the record space in fixed-size batches (id order).
    fn stream_full_scan(
        &self,
        table_id: u64,
        snapshot: Option<u64>,
        pipeline: &mut Pipeline,
    ) -> Result<()> {
        let reader = RowReader::new(self.engine);
        let mut cursor: Option<RecordId> = None;
        loop {
            let batch = reader.scan(table_id, cursor.as_ref(), SCAN_BATCH, snapshot)?;
            if batch.records.is_empty() {
                break;
            }
            for rec in &batch.records {
                if pipeline.offer(rec)? {
                    return Ok(());
                }
            }
            match batch.cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        Ok(())
    }

    /// Stream a declared index in fixed-size batches, resolving each candidate
    /// record at the snapshot and re-checking the residual predicate.
    fn stream_index(
        &self,
        table_id: u64,
        index_plan: &Plan,
        snapshot: Option<u64>,
        pipeline: &mut Pipeline,
    ) -> Result<()> {
        let (idx_prefix, start_tail, end, matcher) = index_bounds(index_plan)?;
        let mut start = idx_prefix.clone();
        start.extend_from_slice(&start_tail);
        if start >= end {
            // A contradictory index range yields no candidates (the residual
            // predicate would reject everything anyway).
            return Ok(());
        }

        let reader = RowReader::new(self.engine);
        let mut last_entry: Option<Vec<u8>> = None;
        loop {
            let spec = RangeSpec::bounded(start.clone(), end.clone(), SCAN_BATCH);
            let entries = self.engine.scan(&spec)?;
            if entries.is_empty() {
                break;
            }
            let full_batch = entries.len() == SCAN_BATCH;
            for (entry, value) in entries {
                if let Some(le) = &last_entry {
                    if &entry <= le {
                        continue;
                    }
                }
                last_entry = Some(entry.clone());
                if !matcher.matches(&entry, &value, idx_prefix.len()) {
                    continue;
                }
                let Some(id) = record_id_from_entry(&entry) else {
                    continue;
                };
                let resolved = match snapshot {
                    Some(ts) => reader.at(table_id, &id, ts)?,
                    None => reader.latest(table_id, &id)?,
                };
                if let Some(rec) = resolved {
                    if pipeline.offer(&rec)? {
                        return Ok(());
                    }
                }
            }
            if !full_batch {
                break;
            }
            // Resume from the last key seen. The range is half-open `[start, end)`
            // so re-reading `start` would re-offer the boundary entry; keeping
            // `last_entry` set makes the `entry <= last_entry` check skip it.
            match &last_entry {
                Some(le) => start = le.clone(),
                None => break,
            }
        }
        Ok(())
    }
}

/// The trailing 16-byte record id of an index entry.
fn record_id_from_entry(entry: &[u8]) -> Option<RecordId> {
    if entry.len() < 16 {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&entry[entry.len() - 16..]);
    Some(RecordId::from_bytes(id))
}

/// How an index entry is verified to belong to the planned query.
enum Matcher {
    /// The canonical key begins with these bytes (ordered index prefix).
    Prefix(Vec<u8>),
    /// The stored value equals this canonical key (hash collision check).
    HashEq(Vec<u8>),
}

impl Matcher {
    fn matches(&self, entry: &[u8], value: &[u8], idx_prefix_len: usize) -> bool {
        match self {
            Matcher::Prefix(part) => {
                let end = match entry.len().checked_sub(16) {
                    Some(e) if e >= idx_prefix_len => e,
                    _ => return false,
                };
                entry[idx_prefix_len..end].starts_with(part)
            }
            Matcher::HashEq(key) => value == key.as_slice(),
        }
    }
}

/// The `(index entry prefix, start tail, exclusive end, matcher)` for an index plan.
type IndexBounds = (Vec<u8>, Vec<u8>, Vec<u8>, Matcher);

fn index_bounds(plan: &Plan) -> Result<IndexBounds> {
    let desc = plan
        .index()
        .expect("index_bounds is only called for index plans");
    let mut idx_prefix = vec![KS_INDEX];
    write_uvarint(&mut idx_prefix, desc.index_id);

    match plan {
        Plan::OrderedScan { .. } => {
            // The whole index, in key order; every entry belongs, so an empty
            // prefix matcher accepts all (it is a pure ordered scan).
            let end = prefix_upper_bound(&idx_prefix).unwrap_or_else(|| vec![KS_INDEX + 1]);
            Ok((idx_prefix, Vec::new(), end, Matcher::Prefix(Vec::new())))
        }
        Plan::HashEquality { value, .. } => {
            let key = encode_value(value)?;
            // One bucket: `idx_prefix || fnv1a_64(key) || record_id`.
            let start_tail = fnv1a_64(&key).to_be_bytes().to_vec();
            let mut bucket = idx_prefix.clone();
            bucket.extend_from_slice(&start_tail);
            let end = prefix_upper_bound(&bucket).unwrap_or_else(|| vec![KS_INDEX + 1]);
            Ok((idx_prefix, start_tail, end, Matcher::HashEq(key)))
        }
        Plan::OrderedEquality { prefix, .. } => {
            let part = encode_prefix(prefix)?;
            let mut upper = idx_prefix.clone();
            upper.extend_from_slice(&part);
            let end = prefix_upper_bound(&upper).unwrap_or_else(|| vec![KS_INDEX + 1]);
            Ok((idx_prefix, part.clone(), end, Matcher::Prefix(part)))
        }
        Plan::OrderedRange {
            prefix,
            lower,
            upper,
            ..
        } => {
            let part = encode_prefix(prefix)?;
            let mut start_tail = part.clone();
            if let Some((lo, _incl)) = lower {
                start_tail.extend_from_slice(&encode_value(lo)?);
            }
            let end = match upper {
                Some((hi, false)) => {
                    let mut e = idx_prefix.clone();
                    e.extend_from_slice(&part);
                    e.extend_from_slice(&encode_value(hi)?);
                    e
                }
                _ => {
                    let mut p = idx_prefix.clone();
                    p.extend_from_slice(&part);
                    prefix_upper_bound(&p).unwrap_or_else(|| vec![KS_INDEX + 1])
                }
            };
            Ok((idx_prefix, start_tail, end, Matcher::Prefix(part)))
        }
        Plan::FullScan => unreachable!("full scan has no index bounds"),
    }
}

/// Encode equality-prefix values as the concatenation of ascending components.
fn encode_prefix(values: &[Value]) -> Result<Vec<u8>> {
    let mut key = IndexKey::new();
    for v in values {
        key.push(v)?;
    }
    Ok(key.into_bytes())
}

/// One collected row: its sort-key values, its id (the tie-breaker), and the
/// projected output. Keeping the key values lets the blocking sort order rows by
/// exactly the position the keyset cursor resumes from ([`compare_positions`]).
type CollectedRow = (Vec<Value>, RecordId, QueryRow);

/// The execution pipeline state.
struct Pipeline {
    predicate: Option<Predicate>,
    keyset: Option<(Vec<Value>, RecordId)>,
    sort: Vec<SortKey>,
    columns: Option<Vec<ColumnId>>,
    page_size: usize,
    max_scanned: usize,
    scanned: usize,
    /// Whether the candidate stream already yields rows in `sort` order.
    ordered_stream: bool,
    rows: Vec<CollectedRow>,
    has_more: bool,
}

impl Pipeline {
    /// Offer one candidate record. Returns `true` when the caller should stop
    /// scanning; a scan-ceiling breach is a hard error, never a silent partial page.
    fn offer(&mut self, rec: &Record) -> Result<bool> {
        self.scanned += 1;
        if self.scanned > self.max_scanned {
            return Err(Error::ResourceLimit(format!(
                "scan ceiling of {} entries exceeded before the page could be satisfied",
                self.max_scanned
            )));
        }
        if let Some(p) = &self.predicate {
            if !p.matches(rec) {
                return Ok(false);
            }
        }
        if self.ordered_stream {
            // The stream is in order, so skipping to just after the keyset
            // position is exact and the scan can stop one row past the page.
            if let Some((last, last_id)) = &self.keyset {
                if !keyset_after(rec, &self.sort, last, *last_id) {
                    return Ok(false);
                }
            }
            if self.rows.len() >= self.page_size {
                // A match beyond the page proves a next page exists; stop.
                self.has_more = true;
                return Ok(true);
            }
        }
        // Buffered mode applies no keyset bound here: the stream is unordered, so
        // the bound is applied after sorting in `into_page`.
        let sort_values: Vec<Value> = self.sort.iter().map(|k| field_of(rec, k.column)).collect();
        self.rows
            .push((sort_values, rec.id, project(rec, &self.columns)));
        Ok(false)
    }

    /// Finalise the page, encoding a resumable cursor when more rows remain.
    fn into_page(mut self, snapshot: Option<u64>) -> Result<QueryPage> {
        let ts = snapshot.unwrap_or(UNPINNED);
        let (rows, next_cursor) = if self.ordered_stream {
            let last = self.rows.last().map(|(v, id, _)| (v.clone(), *id));
            let rows = self.rows.into_iter().map(|(_, _, r)| r).collect();
            (rows, cursor_after(self.has_more, last, ts)?)
        } else {
            // Blocking sort: order by `(sort keys, id)`, then take the page that
            // strictly follows the keyset position.
            let sort = self.sort.clone();
            self.rows
                .sort_by(|a, b| compare_positions(&a.0, a.1, &b.0, b.1, &sort));
            let start = match &self.keyset {
                Some((last, last_id)) => self
                    .rows
                    .iter()
                    .position(|(v, id, _)| {
                        compare_positions(v, *id, last, *last_id, &sort) == Ordering::Greater
                    })
                    .unwrap_or(self.rows.len()),
                None => 0,
            };
            let take = (self.rows.len() - start).min(self.page_size);
            let has_more = self.rows.len() - start > take;
            let last = self.rows[start..start + take]
                .last()
                .map(|(v, id, _)| (v.clone(), *id));
            let rows = self.rows[start..start + take]
                .iter()
                .map(|(_, _, r)| r.clone())
                .collect();
            (rows, cursor_after(has_more, last, ts)?)
        };
        Ok(QueryPage {
            rows,
            next_cursor,
            scanned: self.scanned,
            snapshot_ts: ts,
        })
    }
}

/// Encode the cursor for a page's last row, if a next page remains.
fn cursor_after(
    has_more: bool,
    last: Option<(Vec<Value>, RecordId)>,
    ts: u64,
) -> Result<Option<Vec<u8>>> {
    match (has_more, last) {
        (true, Some((values, id))) => Ok(Some(KeysetCursor::from_row(ts, values, id).encode()?)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::IndexDescriptor;
    use crate::QueryLimits;
    use redunt_core::schema::ColumnId;
    use redunt_index::Index;
    use redunt_storage::{MemoryStore, RecordStore, WriteBatch};

    fn fields(pairs: &[(u32, Value)]) -> Vec<(ColumnId, Value)> {
        pairs
            .iter()
            .map(|(c, v)| (ColumnId(*c), v.clone()))
            .collect()
    }

    /// Insert a row and maintain the given index id over `columns` in one commit.
    fn insert_indexed(
        store: &MemoryStore,
        table_id: u64,
        index: u64,
        columns: &[ColumnId],
        fields: Vec<(ColumnId, Value)>,
    ) -> RecordId {
        let rs = RecordStore::new(store, table_id);
        let rec = rs.insert(fields).unwrap();
        let mut batch = WriteBatch::new();
        let oi = redunt_index::OrderedIndex::new(index);
        let mut key = IndexKey::new();
        let full = rs.get(rec).unwrap().unwrap();
        for c in columns {
            key.push(&field_of(&full, *c)).unwrap();
        }
        oi.put(&mut batch, key.as_bytes(), &rec);
        store.commit(batch).unwrap();
        rec
    }

    #[test]
    fn full_scan_with_predicate_and_limit() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 1);
        for i in 0..10 {
            rs.insert(fields(&[(2, Value::Int(i))])).unwrap();
        }
        let exec = Executor::new(&store);
        let mut spec = QuerySpec::new(1);
        spec.predicate = Some(Predicate::Ge(ColumnId(2), Value::Int(5)));
        spec.sort = vec![SortKey::asc(ColumnId(2))];
        spec.limit = Some(100);
        let page = exec.execute(&spec).unwrap();
        let got: Vec<i64> = page
            .rows
            .iter()
            .map(|r| match &r.values[0].1 {
                Value::Int(i) => *i,
                other => panic!("expected int, got {other:?}"),
            })
            .collect();
        assert_eq!(got, vec![5, 6, 7, 8, 9]);
        assert!(page.next_cursor.is_none());
    }

    #[test]
    fn keyset_pagination_returns_each_row_once() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 5);
        for i in 0..25 {
            rs.insert(fields(&[(2, Value::Int(i))])).unwrap();
        }
        let exec = Executor::new(&store);
        let mut spec = QuerySpec::new(5);
        spec.sort = vec![SortKey::asc(ColumnId(2))];
        spec.limit = Some(7);
        let mut seen = Vec::new();
        loop {
            let page = exec.execute(&spec).unwrap();
            for r in &page.rows {
                match &r.values[0].1 {
                    Value::Int(i) => seen.push(*i),
                    other => panic!("expected int, got {other:?}"),
                }
            }
            match page.next_cursor {
                Some(c) => spec.cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(seen, (0..25).collect::<Vec<i64>>());
    }

    #[test]
    fn ordered_index_equality_uses_index_and_elides_sort() {
        let store = MemoryStore::new();
        let idx = 100;
        let mut ids = Vec::new();
        for i in 0..6 {
            ids.push(insert_indexed(
                &store,
                2,
                idx,
                &[ColumnId(2)],
                fields(&[(2, Value::Int(i % 2)), (3, Value::Int(i))]),
            ));
        }
        let exec = Executor::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(idx, vec![ColumnId(2)])],
        );
        let mut spec = QuerySpec::new(2);
        spec.predicate = Some(Predicate::Eq(ColumnId(2), Value::Int(0)));
        let chosen = exec.explain(&spec);
        assert!(matches!(chosen, Plan::OrderedEquality { .. }));
        let page = exec.execute(&spec).unwrap();
        // Rows with col 2 == 0 are i in {0,2,4}.
        let got: Vec<i64> = page
            .rows
            .iter()
            .map(
                |r| match r.values.iter().find(|(c, _)| *c == ColumnId(3)).unwrap().1 {
                    Value::Int(i) => i,
                    ref other => panic!("expected int, got {other:?}"),
                },
            )
            .collect();
        assert_eq!(got, vec![0, 2, 4]);
    }

    #[test]
    fn scan_ceiling_is_a_hard_error_not_a_silent_truncation() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 3);
        for i in 0..50 {
            rs.insert(fields(&[(2, Value::Int(i))])).unwrap();
        }
        let exec = Executor::new(&store);
        let mut spec = QuerySpec::new(3);
        spec.limits = QueryLimits {
            max_page_size: 100,
            max_rows_scanned: 5,
            max_groups: 10,
        };
        // Need 20 matching rows but only 5 may be examined -> ResourceLimit.
        spec.limit = Some(20);
        let err = exec.execute(&spec).unwrap_err();
        assert!(matches!(err, Error::ResourceLimit(_)), "got {err:?}");
    }

    #[test]
    fn blocking_sort_orders_a_non_indexed_column_across_pages() {
        // No index covers column 3, so the full-scan access path does not provide
        // its order: the executor must buffer and sort, and the keyset cursor must
        // still page over the sorted result with no gaps or repeats — including
        // duplicate sort keys, which the id tie-break must keep total.
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 6);
        for i in 0..40i64 {
            rs.insert(fields(&[(2, Value::Int(i)), (3, Value::Int(i % 4))]))
                .unwrap();
        }
        let exec = Executor::new(&store);
        let mut spec = QuerySpec::new(6);
        spec.sort = vec![SortKey::asc(ColumnId(3))];
        spec.columns = Some(vec![ColumnId(2), ColumnId(3)]);
        spec.limit = Some(6);

        let mut seen = Vec::new();
        loop {
            let page = exec.execute(&spec).unwrap();
            for r in &page.rows {
                let get = |c: ColumnId| {
                    r.values
                        .iter()
                        .find(|(col, _)| *col == c)
                        .unwrap()
                        .1
                        .clone()
                };
                let (Value::Int(payload), Value::Int(key)) = (get(ColumnId(2)), get(ColumnId(3)))
                else {
                    panic!("expected int values");
                };
                seen.push((key, payload));
            }
            match page.next_cursor {
                Some(c) => spec.cursor = Some(c),
                None => break,
            }
        }

        assert_eq!(seen.len(), 40);
        let keys: Vec<i64> = seen.iter().map(|(k, _)| *k).collect();
        assert!(
            keys.windows(2).all(|w| w[0] <= w[1]),
            "sort keys must be non-decreasing: {keys:?}"
        );
        let mut payloads: Vec<i64> = seen.iter().map(|(_, p)| *p).collect();
        payloads.sort();
        assert_eq!(payloads, (0..40i64).collect::<Vec<_>>());
    }

    #[test]
    fn page_size_is_clamped_to_the_ceiling() {
        let store = MemoryStore::new();
        let rs = RecordStore::new(&store, 4);
        for i in 0..20 {
            rs.insert(fields(&[(2, Value::Int(i))])).unwrap();
        }
        let exec = Executor::new(&store);
        let mut spec = QuerySpec::new(4);
        spec.limits = QueryLimits {
            max_page_size: 3,
            ..QueryLimits::default()
        };
        spec.limit = Some(1000);
        let page = exec.execute(&spec).unwrap();
        assert_eq!(page.rows.len(), 3);
        assert!(page.next_cursor.is_some());
    }
}
