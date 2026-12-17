//! Predicates, sort keys, and the shared comparison helpers.
//!
//! SQL three-valued logic is honoured: any comparison involving `NULL` is
//! "unknown" and therefore does **not** match — only `IS NULL` / `IS NOT NULL`
//! test nullness directly. The executor never treats `NULL` as a value that
//! compares equal to anything (`query-execution.md` §4).

use std::cmp::Ordering;

use redunt_core::record::Record;
use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::{RecordId, Value};

use crate::value::cmp_values;

/// A top-level range constraint `(column, lower, upper)`: each non-`None` bound
/// is `(value, inclusive)`. Produced by [`Predicate::collect_ranges`] and
/// consumed by the planner.
pub type RangeConstraint = (ColumnId, Option<(Value, bool)>, Option<(Value, bool)>);

/// The value of `column` on `record`; the id column resolves to the record id.
pub fn field_of(rec: &Record, column: ColumnId) -> Value {
    if column == ID_COLUMN {
        Value::Uuid(rec.id.to_uuid())
    } else {
        rec.field(column).cloned().unwrap_or(Value::Null)
    }
}

/// Compare two values, returning `None` if either is `NULL` (SQL "unknown").
fn cmp_non_null(a: &Value, b: &Value) -> Option<Ordering> {
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        None
    } else {
        Some(cmp_values(a, b))
    }
}

/// A filtering predicate over a single record.
#[derive(Clone, Debug, PartialEq)]
pub enum Predicate {
    /// Always true (an empty/absent filter).
    True,
    /// Always false.
    False,
    /// `column = value`.
    Eq(ColumnId, Value),
    /// `column <> value`.
    Ne(ColumnId, Value),
    /// `column < value`.
    Lt(ColumnId, Value),
    /// `column <= value`.
    Le(ColumnId, Value),
    /// `column > value`.
    Gt(ColumnId, Value),
    /// `column >= value`.
    Ge(ColumnId, Value),
    /// `column IS NULL`.
    IsNull(ColumnId),
    /// `column IS NOT NULL`.
    IsNotNull(ColumnId),
    /// Conjunction (all must match; empty is `true`).
    And(Vec<Predicate>),
    /// Disjunction (any must match; empty is `false`).
    Or(Vec<Predicate>),
    /// Negation.
    Not(Box<Predicate>),
}

impl Predicate {
    /// Whether `rec` satisfies this predicate.
    pub fn matches(&self, rec: &Record) -> bool {
        match self {
            Predicate::True => true,
            Predicate::False => false,
            Predicate::Eq(c, v) => cmp_non_null(&field_of(rec, *c), v) == Some(Ordering::Equal),
            Predicate::Ne(c, v) => {
                cmp_non_null(&field_of(rec, *c), v) == Some(Ordering::Greater)
                    || cmp_non_null(&field_of(rec, *c), v) == Some(Ordering::Less)
            }
            Predicate::Lt(c, v) => cmp_non_null(&field_of(rec, *c), v) == Some(Ordering::Less),
            Predicate::Le(c, v) => matches!(
                cmp_non_null(&field_of(rec, *c), v),
                Some(Ordering::Less) | Some(Ordering::Equal)
            ),
            Predicate::Gt(c, v) => cmp_non_null(&field_of(rec, *c), v) == Some(Ordering::Greater),
            Predicate::Ge(c, v) => matches!(
                cmp_non_null(&field_of(rec, *c), v),
                Some(Ordering::Greater) | Some(Ordering::Equal)
            ),
            Predicate::IsNull(c) => matches!(field_of(rec, *c), Value::Null),
            Predicate::IsNotNull(c) => !matches!(field_of(rec, *c), Value::Null),
            Predicate::And(parts) => parts.iter().all(|p| p.matches(rec)),
            Predicate::Or(parts) => parts.iter().any(|p| p.matches(rec)),
            Predicate::Not(inner) => !inner.matches(rec),
        }
    }

    /// Collect the top-level `column = value` equalities (used by the planner).
    ///
    /// Both a bare `Eq` and an `And` of equalities contribute; anything more
    /// complex is ignored so the planner only uses constraints it can trust.
    pub fn collect_equalities(&self, out: &mut Vec<(ColumnId, Value)>) {
        match self {
            Predicate::Eq(c, v) => out.push((*c, v.clone())),
            Predicate::And(parts) => {
                for p in parts {
                    p.collect_equalities(out);
                }
            }
            _ => {}
        }
    }

    /// Collect the top-level range constraints `(column, lower, upper)` where each
    /// bound is `(value, inclusive)`.
    pub fn collect_ranges(&self, out: &mut Vec<RangeConstraint>) {
        let mut push = |c: ColumnId, lo: Option<(Value, bool)>, hi: Option<(Value, bool)>| {
            out.push((c, lo, hi));
        };
        match self {
            Predicate::Lt(c, v) => push(*c, None, Some((v.clone(), false))),
            Predicate::Le(c, v) => push(*c, None, Some((v.clone(), true))),
            Predicate::Gt(c, v) => push(*c, Some((v.clone(), false)), None),
            Predicate::Ge(c, v) => push(*c, Some((v.clone(), true)), None),
            Predicate::And(parts) => {
                for p in parts {
                    p.collect_ranges(out);
                }
            }
            _ => {}
        }
    }
}

/// Sort direction for one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Ascending.
    Asc,
    /// Descending.
    Desc,
}

/// One `ORDER BY` key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortKey {
    /// The column to order by.
    pub column: ColumnId,
    /// The direction.
    pub direction: Direction,
}

impl SortKey {
    /// An ascending key on `column`.
    pub fn asc(column: ColumnId) -> Self {
        SortKey {
            column,
            direction: Direction::Asc,
        }
    }

    /// A descending key on `column`.
    pub fn desc(column: ColumnId) -> Self {
        SortKey {
            column,
            direction: Direction::Desc,
        }
    }
}

/// Compare two records by a sort spec (ties are left equal; callers break ties
/// deterministically on the record id when they need a stable total order).
pub fn cmp_records(a: &Record, b: &Record, sort: &[SortKey]) -> Ordering {
    for k in sort {
        let va = field_of(a, k.column);
        let vb = field_of(b, k.column);
        let mut o = cmp_values(&va, &vb);
        if k.direction == Direction::Desc {
            o = o.reverse();
        }
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// Compare two keyset positions `(key values, record id)` under `sort`.
///
/// The key values are compared positionally (honouring each key's direction) and
/// the record id is the final ascending tie-breaker, so this is a true total
/// order. It is the single comparison [[`keyset_after`]] and the blocking sort
/// both rely on, keeping resumption and ordering in exact agreement.
pub fn compare_positions(
    a_values: &[Value],
    a_id: RecordId,
    b_values: &[Value],
    b_id: RecordId,
    sort: &[SortKey],
) -> Ordering {
    for (i, k) in sort.iter().enumerate() {
        let a = a_values.get(i).cloned().unwrap_or(Value::Null);
        let b = b_values.get(i).cloned().unwrap_or(Value::Null);
        let mut o = cmp_values(&a, &b);
        if k.direction == Direction::Desc {
            o = o.reverse();
        }
        if o != Ordering::Equal {
            return o;
        }
    }
    a_id.as_bytes().cmp(b_id.as_bytes())
}

/// Whether `rec` sorts strictly after the keyset position, under `sort`.
///
/// Compares a record against a stored tuple of key values plus the last row's id
/// (the tie-breaker), so resuming a page never re-returns or skips a row.
pub fn keyset_after(rec: &Record, sort: &[SortKey], last: &[Value], last_id: RecordId) -> bool {
    let values: Vec<Value> = sort.iter().map(|k| field_of(rec, k.column)).collect();
    compare_positions(&values, rec.id, last, last_id, sort) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::Record;

    fn rec(name: &str, age: i64) -> Record {
        Record::new(
            RecordId::new_v7(),
            1,
            1,
            vec![
                (ColumnId(2), Value::String(name.into())),
                (ColumnId(3), Value::Int(age)),
            ],
        )
        .unwrap()
    }

    #[test]
    fn null_never_matches_comparisons() {
        let r = rec("x", 1);
        // Column 9 is absent -> NULL.
        assert!(!Predicate::Eq(ColumnId(9), Value::Int(1)).matches(&r));
        assert!(!Predicate::Lt(ColumnId(9), Value::Int(1)).matches(&r));
        assert!(Predicate::IsNull(ColumnId(9)).matches(&r));
        assert!(!Predicate::IsNotNull(ColumnId(9)).matches(&r));
    }

    #[test]
    fn and_or_not_compose() {
        let r = rec("x", 30);
        let p = Predicate::And(vec![
            Predicate::Ge(ColumnId(3), Value::Int(18)),
            Predicate::Not(Box::new(Predicate::Eq(
                ColumnId(2),
                Value::String("y".into()),
            ))),
        ]);
        assert!(p.matches(&r));
        let p2 = Predicate::Or(vec![
            Predicate::Eq(ColumnId(2), Value::String("z".into())),
            Predicate::Le(ColumnId(3), Value::Int(10)),
        ]);
        assert!(!p2.matches(&r));
    }

    #[test]
    fn collect_equalities_flattens_and() {
        let p = Predicate::And(vec![
            Predicate::Eq(ColumnId(2), Value::Int(1)),
            Predicate::Eq(ColumnId(3), Value::Int(2)),
        ]);
        let mut out = Vec::new();
        p.collect_equalities(&mut out);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn sort_keys_order_descending_and_ascending() {
        let a = rec("a", 1);
        let b = rec("b", 2);
        assert_eq!(
            cmp_records(&a, &b, &[SortKey::asc(ColumnId(3))]),
            Ordering::Less
        );
        assert_eq!(
            cmp_records(&a, &b, &[SortKey::desc(ColumnId(3))]),
            Ordering::Greater
        );
    }

    #[test]
    fn keyset_after_is_strict_and_direction_aware() {
        let a = rec("a", 1);
        let b = rec("b", 2);
        let sort = [SortKey::asc(ColumnId(3))];
        assert!(keyset_after(&b, &sort, &[Value::Int(1)], a.id));
        assert!(!keyset_after(&a, &sort, &[Value::Int(1)], a.id));
        let dsort = [SortKey::desc(ColumnId(3))];
        assert!(keyset_after(&a, &dsort, &[Value::Int(2)], b.id));
    }
}
