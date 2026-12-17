//! Access-path descriptors and the heuristic planner (`query-execution.md` QE-4).
//!
//! The planner is deliberately small and predictable: it prefers, in order, the
//! longest equality-prefix of an ordered index (with an optional range on the next
//! component), then a hash equality, then an ordered range, and only then a full
//! scan. It never silently chooses a scan when a usable index prefix exists.

use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::Value;
use redunt_index::IndexKind;

use crate::predicate::{Direction, Predicate, RangeConstraint, SortKey};
use crate::QuerySpec;

/// A declared index the planner may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDescriptor {
    /// Stable numeric index id (namespaces entries).
    pub index_id: u64,
    /// Hash (equality only) or ordered (range/prefix).
    pub kind: IndexKind,
    /// Indexed columns, leading component first.
    pub columns: Vec<ColumnId>,
}

impl IndexDescriptor {
    /// An ordered index over `columns` (leading component first).
    pub fn ordered(index_id: u64, columns: Vec<ColumnId>) -> Self {
        IndexDescriptor {
            index_id,
            kind: IndexKind::Ordered,
            columns,
        }
    }

    /// A hash index over a single `column`.
    pub fn hash(index_id: u64, column: ColumnId) -> Self {
        IndexDescriptor {
            index_id,
            kind: IndexKind::Hash,
            columns: vec![column],
        }
    }
}

/// The chosen access path.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Full table scan (no usable index).
    FullScan,
    /// Ordered index scan used purely to provide the requested sort order.
    ///
    /// Chosen when no filter can be pushed but an ordered index already yields
    /// rows in the requested order, eliding the sort step
    /// (`query-execution.md` §5.1 #4).
    OrderedScan {
        /// The index used.
        index: IndexDescriptor,
    },
    /// Hash equality probe on one column.
    HashEquality {
        /// The index used.
        index: IndexDescriptor,
        /// The equated value.
        value: Value,
    },
    /// Ordered index seek on an equality prefix of the leading components.
    OrderedEquality {
        /// The index used.
        index: IndexDescriptor,
        /// Values for the leading components (ascending).
        prefix: Vec<Value>,
        /// How many leading columns the prefix covers.
        prefix_len: usize,
    },
    /// Ordered index range scan: an equality prefix, then a range on the next component.
    OrderedRange {
        /// The index used.
        index: IndexDescriptor,
        /// Values for the leading components (ascending).
        prefix: Vec<Value>,
        /// How many leading columns the prefix covers.
        prefix_len: usize,
        /// Inclusive/exclusive lower bound `(value, inclusive)`.
        lower: Option<(Value, bool)>,
        /// Inclusive/exclusive upper bound `(value, inclusive)`.
        upper: Option<(Value, bool)>,
    },
}

impl Plan {
    /// The index this plan uses, if any.
    pub fn index(&self) -> Option<&IndexDescriptor> {
        match self {
            Plan::FullScan => None,
            Plan::HashEquality { index, .. }
            | Plan::OrderedScan { index }
            | Plan::OrderedEquality { index, .. }
            | Plan::OrderedRange { index, .. } => Some(index),
        }
    }

    /// The order this plan yields rows in, if it is deterministic (`None` = unordered).
    ///
    /// An ordered index returns rows by its trailing components then the record id;
    /// a scan/hash plan returns rows by record id. The id column is the stable
    /// tie-breaker, so this describes a true total order.
    pub fn provided_order(&self) -> Option<Vec<SortKey>> {
        match self {
            Plan::FullScan | Plan::HashEquality { .. } => Some(vec![SortKey::asc(ID_COLUMN)]),
            Plan::OrderedScan { index } => {
                let mut order: Vec<SortKey> =
                    index.columns.iter().map(|c| SortKey::asc(*c)).collect();
                order.push(SortKey::asc(ID_COLUMN));
                Some(order)
            }
            Plan::OrderedEquality {
                index, prefix_len, ..
            }
            | Plan::OrderedRange {
                index, prefix_len, ..
            } => {
                let mut order: Vec<SortKey> = index.columns[*prefix_len..]
                    .iter()
                    .map(|c| SortKey::asc(*c))
                    .collect();
                order.push(SortKey::asc(ID_COLUMN));
                Some(order)
            }
        }
    }

    /// Whether `sort` is a prefix of the order this plan already yields (so an
    /// explicit sort step can be elided — the single most important read win).
    pub fn satisfies_sort(&self, sort: &[SortKey]) -> bool {
        if sort.is_empty() {
            return true;
        }
        match self.provided_order() {
            Some(order) => order.starts_with(sort),
            None => false,
        }
    }
}

fn equality_map(pred: &Option<Predicate>) -> Vec<(ColumnId, Value)> {
    let mut out = Vec::new();
    if let Some(p) = pred {
        p.collect_equalities(&mut out);
    }
    out
}

fn range_map(pred: &Option<Predicate>) -> Vec<RangeConstraint> {
    let mut out = Vec::new();
    if let Some(p) = pred {
        p.collect_ranges(&mut out);
    }
    out
}

/// How many leading `sort` keys this ordered index's physical order satisfies.
///
/// An entry is stored as `key || record_id`, so an ordered index yields rows by
/// its columns ascending and then the record id. This counts the leading sort
/// keys that total order already provides, so a caller can elide the sort.
fn sort_prefix_match(columns: &[ColumnId], sort: &[SortKey]) -> usize {
    let provided_len = columns.len() + 1; // columns..., then the id tie-breaker
    let mut matched = 0;
    for (i, k) in sort.iter().enumerate() {
        if i >= provided_len {
            break;
        }
        let provided_col = if i < columns.len() {
            columns[i]
        } else {
            ID_COLUMN
        };
        if k.direction == Direction::Asc && k.column == provided_col {
            matched += 1;
        } else {
            break;
        }
    }
    matched
}

/// Choose an access path for `spec` from the declared `indexes`.
pub fn plan(spec: &QuerySpec, indexes: &[IndexDescriptor]) -> Plan {
    let eq = equality_map(&spec.predicate);
    let ranges = range_map(&spec.predicate);
    let lookup_eq = |c: ColumnId| eq.iter().find(|(col, _)| *col == c).map(|(_, v)| v.clone());
    let lookup_range = |c: ColumnId| {
        ranges
            .iter()
            .find(|(col, _, _)| *col == c)
            .map(|(_, lo, hi)| (lo.clone(), hi.clone()))
    };

    let mut best: Option<(i32, Plan)> = None;
    let consider = |score: i32, candidate: Plan, best: &mut Option<(i32, Plan)>| {
        let better = match best {
            Some((s, _)) => score > *s,
            None => true,
        };
        if better {
            *best = Some((score, candidate));
        }
    };

    for idx in indexes {
        match idx.kind {
            IndexKind::Ordered => {
                // Longest leading equality prefix.
                let mut prefix = Vec::new();
                let mut k = 0usize;
                while k < idx.columns.len() {
                    match lookup_eq(idx.columns[k]) {
                        Some(v) => {
                            prefix.push(v);
                            k += 1;
                        }
                        None => break,
                    }
                }
                if k > 0 {
                    consider(
                        10 + k as i32,
                        Plan::OrderedEquality {
                            index: idx.clone(),
                            prefix: prefix.clone(),
                            prefix_len: k,
                        },
                        &mut best,
                    );
                }
                // An optional range on the component right after the prefix.
                if k < idx.columns.len() {
                    if let Some((lo, hi)) = lookup_range(idx.columns[k]) {
                        if lo.is_some() || hi.is_some() {
                            consider(
                                11 + k as i32,
                                Plan::OrderedRange {
                                    index: idx.clone(),
                                    prefix: prefix.clone(),
                                    prefix_len: k,
                                    lower: lo,
                                    upper: hi,
                                },
                                &mut best,
                            );
                        }
                    }
                }
                // Serve the requested sort from the index order when it matches
                // (§5.1 #4). Scored below every filter plan so an index that can
                // also narrow the rows is preferred; capped at 7 so it never
                // outranks a hash equality (8) or any prefix/range plan.
                if !spec.sort.is_empty() {
                    let matched = sort_prefix_match(&idx.columns, &spec.sort);
                    if matched > 0 {
                        consider(
                            3 + matched.min(4) as i32,
                            Plan::OrderedScan { index: idx.clone() },
                            &mut best,
                        );
                    }
                }
            }
            IndexKind::Hash => {
                if let Some((col, value)) = eq.iter().find(|(c, _)| idx.columns.contains(c)) {
                    let _ = col;
                    consider(
                        8,
                        Plan::HashEquality {
                            index: idx.clone(),
                            value: value.clone(),
                        },
                        &mut best,
                    );
                }
            }
        }
    }

    match best {
        Some((_, p)) => p,
        None => Plan::FullScan,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QueryLimits;

    fn spec(pred: Option<Predicate>, sort: Vec<SortKey>) -> QuerySpec {
        QuerySpec {
            table_id: 1,
            predicate: pred,
            sort,
            columns: None,
            limit: None,
            cursor: None,
            snapshot_ts: None,
            limits: QueryLimits::default(),
        }
    }

    #[test]
    fn picks_ordered_equality_prefix() {
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(2), ColumnId(3)])];
        let p = plan(
            &spec(Some(Predicate::Eq(ColumnId(2), Value::Int(5))), vec![]),
            &indexes,
        );
        match p {
            Plan::OrderedEquality {
                prefix, prefix_len, ..
            } => {
                assert_eq!(prefix, vec![Value::Int(5)]);
                assert_eq!(prefix_len, 1);
            }
            other => panic!("expected ordered equality, got {other:?}"),
        }
    }

    #[test]
    fn picks_range_on_trailing_component() {
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(2), ColumnId(3)])];
        let pred = Predicate::And(vec![
            Predicate::Eq(ColumnId(2), Value::Int(5)),
            Predicate::Gt(ColumnId(3), Value::Int(10)),
        ]);
        let p = plan(&spec(Some(pred), vec![]), &indexes);
        match p {
            Plan::OrderedRange {
                prefix_len, lower, ..
            } => {
                assert_eq!(prefix_len, 1);
                assert_eq!(lower, Some((Value::Int(10), false)));
            }
            other => panic!("expected ordered range, got {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_full_scan_without_index() {
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(7)])];
        let p = plan(
            &spec(Some(Predicate::Eq(ColumnId(2), Value::Int(1))), vec![]),
            &indexes,
        );
        assert_eq!(p, Plan::FullScan);
    }

    #[test]
    fn hash_equality_when_no_ordered_prefix() {
        let indexes = vec![IndexDescriptor::hash(3, ColumnId(2))];
        let p = plan(
            &spec(Some(Predicate::Eq(ColumnId(2), Value::Int(1))), vec![]),
            &indexes,
        );
        assert!(matches!(p, Plan::HashEquality { .. }));
    }

    #[test]
    fn sort_elision_when_index_order_matches() {
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(2)])];
        let p = plan(
            &spec(Some(Predicate::Eq(ColumnId(2), Value::Int(1))), vec![]),
            &indexes,
        );
        // Equal on col 2; index yields order by (record id) == id column.
        assert!(p.satisfies_sort(&[SortKey::asc(ID_COLUMN)]));
        // A sort on col 3 is not provided.
        assert!(!p.satisfies_sort(&[SortKey::asc(ColumnId(3))]));
    }

    #[test]
    fn full_scan_provides_id_order() {
        assert!(Plan::FullScan.satisfies_sort(&[SortKey::asc(ID_COLUMN)]));
        assert!(!Plan::FullScan.satisfies_sort(&[SortKey::asc(ColumnId(2))]));
    }

    #[test]
    fn ordered_scan_is_chosen_to_provide_the_requested_sort() {
        // No filter, but an ordered index on the sort column: the planner must use
        // it to yield rows already in order rather than scanning and sorting.
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(2)])];
        let p = plan(&spec(None, vec![SortKey::asc(ColumnId(2))]), &indexes);
        assert!(matches!(p, Plan::OrderedScan { .. }), "got {p:?}");
        assert!(p.satisfies_sort(&[SortKey::asc(ColumnId(2))]));
        // The index does not provide id-only order: col2 must be constant first.
        assert!(!p.satisfies_sort(&[SortKey::asc(ID_COLUMN)]));
    }

    #[test]
    fn a_filter_plan_outranks_an_ordered_scan() {
        // With an equality filter the seek must win even though the index could
        // also provide the sort (fewer decoded rows beats eliding a sort).
        let indexes = vec![IndexDescriptor::ordered(1, vec![ColumnId(2)])];
        let p = plan(
            &spec(
                Some(Predicate::Eq(ColumnId(2), Value::Int(1))),
                vec![SortKey::asc(ColumnId(2))],
            ),
            &indexes,
        );
        assert!(matches!(p, Plan::OrderedEquality { .. }), "got {p:?}");
    }
}
