//! Bounded streaming aggregation (`query-execution.md` QE-3: `COUNT`/`SUM`/`MIN`/`MAX`).
//!
//! Records are consumed **one at a time** ([`QueryAggregate::accumulate`]) into a
//! `BTreeMap` keyed by the group values, so the only state that grows is the number
//! of distinct groups — the classic aggregation risk the specification calls out.
//! That cardinality is capped by [`QueryLimits::max_groups`]: exceeding it is a hard
//! [`Error::ResourceLimit`], never a silent drop of groups.
//!
//! Groups are reported in ascending key order using the shared total order
//! ([`crate::value::cmp_values`]), so the output is deterministic and matches an
//! ordered index scan over the group columns.
//!
//! ## Semantics (SQL-aligned)
//!
//! - `COUNT(*)` counts every input row; `COUNT(col)` counts non-`NULL` values.
//! - `SUM`/`MIN`/`MAX` ignore `NULL`; `SUM` of an empty group is `NULL`.
//! - `SUM` is exact for integers (`i128` accumulator) and degrades to `f64` only
//!   when a `Float`/`Decimal` is seen or the integer sum overflows `i128` (documented,
//!   not silently wrong).
//! - `MIN`/`MAX` use the total order, so they are well-defined across mixed types.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use redunt_core::record::Record;
use redunt_core::schema::ColumnId;
use redunt_core::Value;

use crate::error::{Error, Result};
use crate::predicate::field_of;
use crate::value::{cmp_values, numeric_f64};
use crate::QueryLimits;

/// The aggregate function to compute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFunc {
    /// `COUNT(*)`: number of input rows.
    CountStar,
    /// `COUNT(column)`: number of non-`NULL` values.
    Count,
    /// `SUM(column)`: exact integer sum, `f64` on mixed inputs.
    Sum,
    /// `MIN(column)`: smallest value under the total order.
    Min,
    /// `MAX(column)`: largest value under the total order.
    Max,
}

impl AggFunc {
    /// Whether this function needs a source column (`COUNT(*)` does not).
    pub fn column_required(self) -> bool {
        !matches!(self, AggFunc::CountStar)
    }
}

/// One aggregate expression: a function, an optional source column, and an alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AggExpr {
    /// The function to compute.
    pub func: AggFunc,
    /// The source column (`None` only for [`AggFunc::CountStar`]).
    pub column: Option<ColumnId>,
    /// Output name for this aggregate.
    pub alias: String,
}

impl AggExpr {
    /// `COUNT(*)` with the given alias.
    pub fn count_star(alias: impl Into<String>) -> Self {
        AggExpr {
            func: AggFunc::CountStar,
            column: None,
            alias: alias.into(),
        }
    }

    /// `COUNT(column)` with the given alias.
    pub fn count(column: ColumnId, alias: impl Into<String>) -> Self {
        AggExpr {
            func: AggFunc::Count,
            column: Some(column),
            alias: alias.into(),
        }
    }

    /// `SUM(column)` with the given alias.
    pub fn sum(column: ColumnId, alias: impl Into<String>) -> Self {
        AggExpr {
            func: AggFunc::Sum,
            column: Some(column),
            alias: alias.into(),
        }
    }

    /// `MIN(column)` with the given alias.
    pub fn min(column: ColumnId, alias: impl Into<String>) -> Self {
        AggExpr {
            func: AggFunc::Min,
            column: Some(column),
            alias: alias.into(),
        }
    }

    /// `MAX(column)` with the given alias.
    pub fn max(column: ColumnId, alias: impl Into<String>) -> Self {
        AggExpr {
            func: AggFunc::Max,
            column: Some(column),
            alias: alias.into(),
        }
    }
}

/// A group key: the values of the group-by columns, compared with the shared
/// total order (`cmp_values`) so it is a valid `BTreeMap` key.
#[derive(Clone, Debug)]
struct GroupKey(Vec<Value>);

impl PartialEq for GroupKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for GroupKey {}
impl PartialOrd for GroupKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for GroupKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.0.len().min(other.0.len());
        for i in 0..n {
            let o = cmp_values(&self.0[i], &other.0[i]);
            if o != Ordering::Equal {
                return o;
            }
        }
        self.0.len().cmp(&other.0.len())
    }
}

/// One aggregate's running state.
#[derive(Clone, Debug)]
pub enum Accumulator {
    /// A `COUNT(*)`/`COUNT(col)` count.
    Count(u64),
    /// A `SUM` accumulator: exact `i128` until a float appears or it overflows.
    Sum {
        /// Exact integer subtotal.
        int: i128,
        /// Floating subtotal, used once `is_float` is set.
        float: f64,
        /// Whether the accumulator has switched to floating point.
        is_float: bool,
        /// Whether any non-`NULL` value has been folded (else `SUM` is `NULL`).
        seen: bool,
    },
    /// A running `MIN`.
    Min(Option<Value>),
    /// A running `MAX`.
    Max(Option<Value>),
}

impl Accumulator {
    /// A fresh accumulator for `func`.
    pub fn new(func: AggFunc) -> Self {
        match func {
            AggFunc::CountStar | AggFunc::Count => Accumulator::Count(0),
            AggFunc::Sum => Accumulator::Sum {
                int: 0,
                float: 0.0,
                is_float: false,
                seen: false,
            },
            AggFunc::Min => Accumulator::Min(None),
            AggFunc::Max => Accumulator::Max(None),
        }
    }

    /// Fold one record into this accumulator.
    pub fn accumulate(&mut self, expr: &AggExpr, rec: &Record) -> Result<()> {
        match self {
            Accumulator::Count(n) => match expr.func {
                AggFunc::CountStar => *n += 1,
                AggFunc::Count => {
                    let v = field_of(rec, expr.column.expect("COUNT requires a column"));
                    if !matches!(v, Value::Null) {
                        *n += 1;
                    }
                }
                other => return Err(misuse("Count", other)),
            },
            Accumulator::Sum {
                int,
                float,
                is_float,
                seen,
            } => {
                let col = expr.column.expect("SUM requires a column");
                match field_of(rec, col) {
                    Value::Null => {}
                    Value::Int(i) => {
                        *seen = true;
                        if *is_float {
                            *float += i as f64;
                        } else {
                            match int.checked_add(i as i128) {
                                Some(next) => *int = next,
                                None => {
                                    *float = *int as f64 + i as f64;
                                    *is_float = true;
                                }
                            }
                        }
                    }
                    v @ Value::Float(_) | v @ Value::Decimal { .. } => {
                        let f = numeric_f64(&v).expect("float/decimal is numeric");
                        *seen = true;
                        if !*is_float {
                            *float = *int as f64;
                            *is_float = true;
                        }
                        *float += f;
                    }
                    other => {
                        return Err(Error::InvalidQuery(format!(
                            "SUM requires a numeric column, got {}",
                            type_name(&other)
                        )))
                    }
                }
            }
            Accumulator::Min(cur) => {
                let v = field_of(rec, expr.column.expect("MIN requires a column"));
                if !matches!(v, Value::Null)
                    && cur
                        .as_ref()
                        .is_none_or(|c| cmp_values(&v, c) == Ordering::Less)
                {
                    *cur = Some(v);
                }
            }
            Accumulator::Max(cur) => {
                let v = field_of(rec, expr.column.expect("MAX requires a column"));
                if !matches!(v, Value::Null)
                    && cur
                        .as_ref()
                        .is_none_or(|c| cmp_values(&v, c) == Ordering::Greater)
                {
                    *cur = Some(v);
                }
            }
        }
        Ok(())
    }

    /// Produce the final value. The accumulator variant determines the shape.
    pub fn finish(self) -> Value {
        match self {
            Accumulator::Count(n) => Value::Int(n as i64),
            Accumulator::Sum {
                int,
                float,
                is_float,
                seen,
            } => {
                if !seen {
                    Value::Null
                } else if is_float {
                    Value::Float(float)
                } else if let Ok(n) = i64::try_from(int) {
                    Value::Int(n)
                } else {
                    Value::Float(int as f64)
                }
            }
            Accumulator::Min(v) | Accumulator::Max(v) => v.unwrap_or(Value::Null),
        }
    }
}

fn misuse(context: &str, func: AggFunc) -> Error {
    Error::InvalidQuery(format!("{context} accumulator cannot serve {func:?}"))
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Decimal { .. } => "decimal",
        Value::String(_) => "string",
        Value::Bytes(_) => "bytes",
        Value::Uuid(_) => "uuid",
        Value::Timestamp(_) => "timestamp",
        Value::Json(_) => "json",
    }
}

/// One output row of an aggregation.
#[derive(Clone, Debug, PartialEq)]
pub struct AggregateRow {
    /// The group-by values, in group-by column order.
    pub group: Vec<Value>,
    /// The aggregate values, in [`AggExpr`] order.
    pub values: Vec<Value>,
}

/// The completed aggregation result.
#[derive(Clone, Debug, PartialEq)]
pub struct AggregateResult {
    /// The group-by columns (empty for a global aggregate).
    pub group_by: Vec<ColumnId>,
    /// The aggregate output names, in [`AggExpr`] order.
    pub aliases: Vec<String>,
    /// The grouped rows, ordered ascending by group key.
    pub rows: Vec<AggregateRow>,
}

/// A bounded streaming group-by aggregator.
pub struct QueryAggregate {
    group_by: Vec<ColumnId>,
    aggs: Vec<AggExpr>,
    limits: QueryLimits,
    groups: BTreeMap<GroupKey, Vec<Accumulator>>,
}

impl QueryAggregate {
    /// Create an aggregator, validating the expressions.
    pub fn new(group_by: Vec<ColumnId>, aggs: Vec<AggExpr>, limits: QueryLimits) -> Result<Self> {
        if aggs.is_empty() {
            return Err(Error::InvalidQuery(
                "aggregate requires at least one expression".into(),
            ));
        }
        for a in &aggs {
            if a.func.column_required() && a.column.is_none() {
                return Err(Error::InvalidQuery(format!(
                    "aggregate '{}' requires a source column",
                    a.alias
                )));
            }
        }
        Ok(QueryAggregate {
            group_by,
            aggs,
            limits,
            groups: BTreeMap::new(),
        })
    }

    /// Fold one record into the aggregation.
    pub fn accumulate(&mut self, rec: &Record) -> Result<()> {
        let Self {
            group_by,
            aggs,
            limits,
            groups,
        } = self;
        let key = GroupKey(group_by.iter().map(|c| field_of(rec, *c)).collect());
        if !groups.contains_key(&key) {
            if groups.len() >= limits.max_groups {
                return Err(Error::ResourceLimit(format!(
                    "group cardinality ceiling of {} exceeded",
                    limits.max_groups
                )));
            }
            let fresh = aggs.iter().map(|a| Accumulator::new(a.func)).collect();
            groups.insert(key.clone(), fresh);
        }
        let accs = groups.get_mut(&key).expect("inserted above");
        for (acc, expr) in accs.iter_mut().zip(aggs.iter()) {
            acc.accumulate(expr, rec)?;
        }
        Ok(())
    }

    /// The number of distinct groups accumulated so far.
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Consume the aggregator and produce the ordered result.
    pub fn finish(self) -> AggregateResult {
        let Self {
            group_by,
            aggs,
            groups,
            ..
        } = self;
        let aliases = aggs.iter().map(|a| a.alias.clone()).collect();
        let rows = groups
            .into_iter()
            .map(|(key, accs)| AggregateRow {
                group: key.0,
                values: accs.into_iter().map(Accumulator::finish).collect(),
            })
            .collect();
        AggregateResult {
            group_by,
            aliases,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::RecordId;

    fn rec(name: &str, dept: &str, salary: Option<i64>) -> Record {
        let mut fields = vec![
            (ColumnId(2), Value::String(name.into())),
            (ColumnId(3), Value::String(dept.into())),
        ];
        if let Some(s) = salary {
            fields.push((ColumnId(4), Value::Int(s)));
        }
        Record::new(RecordId::new_v7(), 1, 1, fields).unwrap()
    }

    #[test]
    fn group_by_count_sum_min_max() {
        let mut agg = QueryAggregate::new(
            vec![ColumnId(3)],
            vec![
                AggExpr::count_star("n"),
                AggExpr::sum(ColumnId(4), "total"),
                AggExpr::min(ColumnId(4), "lo"),
                AggExpr::max(ColumnId(4), "hi"),
            ],
            QueryLimits::default(),
        )
        .unwrap();
        agg.accumulate(&rec("a", "eng", Some(10))).unwrap();
        agg.accumulate(&rec("b", "eng", Some(30))).unwrap();
        agg.accumulate(&rec("c", "ops", Some(5))).unwrap();
        let result = agg.finish();
        assert_eq!(result.rows.len(), 2);
        // eng sorts before ops.
        assert_eq!(result.rows[0].group, vec![Value::String("eng".into())]);
        assert_eq!(
            result.rows[0].values,
            vec![
                Value::Int(2),
                Value::Int(40),
                Value::Int(10),
                Value::Int(30)
            ]
        );
        assert_eq!(
            result.rows[1].values,
            vec![Value::Int(1), Value::Int(5), Value::Int(5), Value::Int(5)]
        );
    }

    #[test]
    fn count_ignores_null_but_count_star_does_not() {
        let mut agg = QueryAggregate::new(
            vec![],
            vec![
                AggExpr::count_star("all"),
                AggExpr::count(ColumnId(4), "paid"),
            ],
            QueryLimits::default(),
        )
        .unwrap();
        agg.accumulate(&rec("a", "eng", Some(1))).unwrap();
        agg.accumulate(&rec("b", "eng", None)).unwrap();
        let result = agg.finish();
        assert_eq!(result.rows[0].values, vec![Value::Int(2), Value::Int(1)]);
    }

    #[test]
    fn sum_mixes_int_and_float_via_f64() {
        let mut agg = QueryAggregate::new(
            vec![],
            vec![AggExpr::sum(ColumnId(4), "s")],
            QueryLimits::default(),
        )
        .unwrap();
        agg.accumulate(&rec("a", "eng", Some(2))).unwrap();
        let mixed = Record::new(
            RecordId::new_v7(),
            1,
            1,
            vec![(ColumnId(4), Value::Float(0.5))],
        )
        .unwrap();
        agg.accumulate(&mixed).unwrap();
        let result = agg.finish();
        assert_eq!(result.rows[0].values, vec![Value::Float(2.5)]);
    }

    #[test]
    fn group_cardinality_ceiling_is_enforced() {
        let limits = QueryLimits {
            max_groups: 2,
            ..QueryLimits::default()
        };
        let mut agg =
            QueryAggregate::new(vec![ColumnId(3)], vec![AggExpr::count_star("n")], limits).unwrap();
        agg.accumulate(&rec("a", "eng", None)).unwrap();
        agg.accumulate(&rec("b", "ops", None)).unwrap();
        let err = agg.accumulate(&rec("c", "sales", None)).unwrap_err();
        assert!(matches!(err, Error::ResourceLimit(_)), "got {err:?}");
    }

    #[test]
    fn empty_group_is_null_for_min_max_sum() {
        let mut agg = QueryAggregate::new(
            vec![ColumnId(3)],
            vec![
                AggExpr::sum(ColumnId(4), "s"),
                AggExpr::min(ColumnId(4), "lo"),
            ],
            QueryLimits::default(),
        )
        .unwrap();
        agg.accumulate(&rec("a", "eng", None)).unwrap();
        let result = agg.finish();
        assert_eq!(result.rows[0].values, vec![Value::Null, Value::Null]);
    }
}
