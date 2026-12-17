//! ReduntDB query-execution kernel (WS4 / M5; `query-execution.md`, ADR-004/005/006).
//!
//! This crate implements the Phase 0 **flat execution pipeline** — scan or index
//! seek → filter → projection pruning → sort → limit → keyset pagination — plus a
//! bounded streaming aggregator and the on-demand resolver for query-backed
//! (`QUERY MIMIC`) fields. It is deliberately *not* a SQL engine (`query-execution.md`
//! §7/QE-6): the SQL surface is a thin layer over this kernel, and anything outside
//! the documented scope fails loudly ([`Error::Unsupported`]) instead of silently
//! returning wrong or partial results.
//!
//! ## Design commitments carried from the specification
//!
//! - **No JOIN by default** (QE-1): denormalized access is served by projections and
//!   query-backed fields, not by join-centric plans.
//! - **Index-first** (QE-3/QE-4): the planner is a small, predictable heuristic that
//!   never silently scans when a usable index prefix exists.
//! - **Bounded work** (ADR-008, QE-5): every query enforces row/page/group ceilings
//!   and executes locally; a ceiling breach is an error, never a silent truncation.
//! - **Order agreement**: the executor, the keyset cursor, and the canonical index
//!   codec share one total order ([`value::cmp_values`]), so a sort and an index
//!   scan produce byte-identical ordering.

pub mod aggregate;
pub mod cursor;
pub mod error;
pub mod exec;
pub mod mimic;
pub mod plan;
pub mod predicate;
pub mod row;
pub mod value;

pub use aggregate::{Accumulator, AggExpr, AggFunc, AggregateResult, AggregateRow, QueryAggregate};
pub use cursor::KeysetCursor;
pub use error::{Error, Result};
pub use exec::Executor;
pub use mimic::{MimicResolver, QueryBackedField};
pub use plan::{plan, IndexDescriptor, Plan};
pub use predicate::{field_of, Direction, Predicate, RangeConstraint, SortKey};
pub use row::{RowReader, ScanBatch};
pub use value::{cmp_values, numeric_f64, rank};

use redunt_core::record::Record;
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};

/// Default ceiling on a single returned page (also the default `max_page_size`).
///
/// A caller may request fewer rows than this; a larger `limit` is clamped to it so
/// a single request can never be asked to materialize an unbounded result.
pub const DEFAULT_MAX_PAGE_SIZE: usize = 10_000;

/// Default ceiling on version-chain entries a single query may examine.
pub const DEFAULT_MAX_ROWS_SCANNED: usize = 1_000_000;

/// Default ceiling on distinct groups a streaming aggregation may hold.
pub const DEFAULT_MAX_GROUPS: usize = 100_000;

/// The sentinel `snapshot_ts` meaning "not pinned" (read the newest committed
/// version). A real `CommitTs` allocated by the transaction manager is `>= 1`.
pub const UNPINNED: u64 = 0;

/// Per-query resource ceilings (ADR-008 bounded work; QE-2 §3, QE-3 §4).
///
/// These are enforced, not advisory: exceeding [`QueryLimits::max_rows_scanned`]
/// or [`QueryLimits::max_groups`] is a hard [`Error::ResourceLimit`], and a
/// requested `limit` above [`QueryLimits::max_page_size`] is clamped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryLimits {
    /// Largest page this query may return (a larger `limit` is clamped to this).
    pub max_page_size: usize,
    /// Largest number of version-chain entries the scan may examine.
    pub max_rows_scanned: usize,
    /// Largest number of distinct groups a group-by may accumulate.
    pub max_groups: usize,
}

impl Default for QueryLimits {
    fn default() -> Self {
        QueryLimits {
            max_page_size: DEFAULT_MAX_PAGE_SIZE,
            max_rows_scanned: DEFAULT_MAX_ROWS_SCANNED,
            max_groups: DEFAULT_MAX_GROUPS,
        }
    }
}

impl QueryLimits {
    /// Tighten every ceiling to at most the given value (used by the MIMIC
    /// resolver so a nested source query can never exceed its parent's budget).
    pub fn capped_at(self, ceiling: QueryLimits) -> Self {
        QueryLimits {
            max_page_size: self.max_page_size.min(ceiling.max_page_size),
            max_rows_scanned: self.max_rows_scanned.min(ceiling.max_rows_scanned),
            max_groups: self.max_groups.min(ceiling.max_groups),
        }
    }
}

/// A single-table flat query request (`query-execution.md` QE-1 pipeline).
///
/// A spec is fully self-contained: it names the source `table_id`, an optional
/// residual [`Predicate`], the requested [`SortKey`]s, an optional output-column
/// projection, a page `limit`, and an optional pagination `cursor`. It never
/// references a second table — joins are expressed as query-backed fields
/// ([`QueryBackedField`]) instead.
#[derive(Clone, Debug, PartialEq)]
pub struct QuerySpec {
    /// The authoritative table to read.
    pub table_id: u64,
    /// Residual filter applied to every candidate record (always authoritative,
    /// even when an index narrowed the candidate set).
    pub predicate: Option<Predicate>,
    /// Requested output order (empty = the access path's natural order).
    pub sort: Vec<SortKey>,
    /// Output columns; `None` = every stored column (id is always available).
    pub columns: Option<Vec<ColumnId>>,
    /// Requested page size; clamped to [`QueryLimits::max_page_size`].
    pub limit: Option<usize>,
    /// Opaque keyset cursor from a previous page ([`KeysetCursor::decode`]).
    pub cursor: Option<Vec<u8>>,
    /// Pin reads to this `CommitTs` (`None`/0 = newest committed).
    pub snapshot_ts: Option<u64>,
    /// Resource ceilings for this request.
    pub limits: QueryLimits,
}

impl QuerySpec {
    /// A spec over `table_id` with default limits and no predicate/sort/cursor.
    pub fn new(table_id: u64) -> Self {
        QuerySpec {
            table_id,
            predicate: None,
            sort: Vec::new(),
            columns: None,
            limit: None,
            cursor: None,
            snapshot_ts: None,
            limits: QueryLimits::default(),
        }
    }
}

/// One projected result row.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryRow {
    /// The record id (always present, regardless of the column projection).
    pub id: RecordId,
    /// Projected `(column, value)` pairs, in projection order.
    pub values: Vec<(ColumnId, Value)>,
}

/// A page of query results plus its resumable cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryPage {
    /// The returned rows (at most the effective page size).
    pub rows: Vec<QueryRow>,
    /// Pass to the next request's `cursor`; `None` once the result set is exhausted.
    pub next_cursor: Option<Vec<u8>>,
    /// Version-chain / index entries examined to produce this page.
    pub scanned: usize,
    /// The snapshot the page was resolved at ([`UNPINNED`] if unpinned).
    pub snapshot_ts: u64,
}

/// Project `rec` onto the requested columns.
pub(crate) fn project(rec: &Record, columns: &Option<Vec<ColumnId>>) -> QueryRow {
    let values = match columns {
        Some(cols) => cols
            .iter()
            .map(|c| (*c, field_of(rec, *c)))
            .collect::<Vec<_>>(),
        None => rec.fields.clone(),
    };
    QueryRow { id: rec.id, values }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_default_and_cap() {
        let d = QueryLimits::default();
        assert_eq!(d.max_page_size, DEFAULT_MAX_PAGE_SIZE);
        let tight = QueryLimits {
            max_page_size: 10,
            max_rows_scanned: 20,
            max_groups: 30,
        };
        let capped = d.capped_at(tight);
        assert_eq!(capped, tight);
        let loose = QueryLimits {
            max_page_size: usize::MAX,
            max_rows_scanned: usize::MAX,
            max_groups: usize::MAX,
        };
        assert_eq!(tight.capped_at(loose), tight);
    }

    #[test]
    fn project_all_vs_subset() {
        let rec = Record::new(
            RecordId::new_v7(),
            1,
            1,
            vec![(ColumnId(2), Value::Int(1)), (ColumnId(3), Value::Int(2))],
        )
        .unwrap();
        let all = project(&rec, &None);
        assert_eq!(all.values.len(), 2);
        let subset = project(&rec, &Some(vec![ColumnId(3)]));
        assert_eq!(subset.values, vec![(ColumnId(3), Value::Int(2))]);
    }
}
