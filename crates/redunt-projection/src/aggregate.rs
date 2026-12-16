//! Incremental aggregate accumulators (M4.5, `projection-engine.md` §3B).
//!
//! [`AggState`] maintains `COUNT`, `SUM`, `MIN`, and `MAX` **incrementally**: a
//! change to one contributing value is `O(1)` for `COUNT`/`SUM` and `O(log n)` for
//! `MIN`/`MAX`. `MIN`/`MAX` keep a multiset of the contributing values, so removing
//! the *current extremum* (the classic incremental-aggregate hazard) recovers the
//! new extremum immediately instead of returning a stale value — no full rescan.
//!
//! The accumulator is a plain typed value: the engine persists it in the
//! projection state keyspace ([`crate::storage::state_agg_prefix`]) so progress
//! survives a restart, and reconstructs it per group during maintenance. All
//! definitions are typed ([`AggKind`]); no user-defined executable code is
//! involved (`PLAN.md` §5, M4 scope).
//!
//! ## Numeric semantics
//!
//! `SUM` is exact while every contributing value is an integer or a decimal with a
//! single shared `scale`; the first `Float` (or a second decimal scale) degrades
//! the accumulator to `f64`, which is documented, not silently wrong. `MIN`/`MAX`
//! order values with the canonical ADR-004 key encoding ([`redunt_index`]), so the
//! extremum is consistent with index ordering; `NULL` values are skipped, as in
//! SQL aggregates.

use std::collections::BTreeMap;

use redunt_core::Value;
use redunt_index::encode_value;

use crate::codec::{Reader, Writer};
use crate::error::{Error, Result};

/// The incremental aggregate kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggKind {
    /// Count of contributing rows (ignores the value).
    Count,
    /// Sum of a numeric column.
    Sum,
    /// Minimum of an orderable column.
    Min,
    /// Maximum of an orderable column.
    Max,
}

impl AggKind {
    /// The durable tag.
    pub fn tag(self) -> u8 {
        match self {
            AggKind::Count => 0,
            AggKind::Sum => 1,
            AggKind::Min => 2,
            AggKind::Max => 3,
        }
    }

    /// Decode a durable tag.
    pub fn from_tag(tag: u8) -> Result<Self> {
        Ok(match tag {
            0 => AggKind::Count,
            1 => AggKind::Sum,
            2 => AggKind::Min,
            3 => AggKind::Max,
            t => return Err(Error::Corrupt(format!("unknown aggregate kind {t}"))),
        })
    }

    /// A human-readable name.
    pub fn as_str(self) -> &'static str {
        match self {
            AggKind::Count => "count",
            AggKind::Sum => "sum",
            AggKind::Min => "min",
            AggKind::Max => "max",
        }
    }
}

/// `10^scale` as an `i128`, or `None` on overflow (`scale > 38`).
fn pow10(scale: u32) -> Option<i128> {
    if scale > 38 {
        return None;
    }
    let mut v: i128 = 1;
    for _ in 0..scale {
        v = v.checked_mul(10)?;
    }
    Some(v)
}

/// The `f64` approximation of an exact `(unscaled, scale)` fixed-point number.
fn exact_to_f64(unscaled: i128, scale: u32) -> f64 {
    (unscaled as f64) / 10f64.powi(scale as i32)
}

/// An incrementally maintained aggregate over one group.
#[derive(Clone, Debug)]
pub struct AggState {
    kind: AggKind,
    /// Contributing rows (`COUNT`).
    rows: i64,
    /// Contributing values (`SUM`/`MIN`/`MAX`).
    count: u64,
    /// Whether any non-null value has been added (`SUM`).
    positive: bool,
    /// Decimal scale of the exact sum.
    scale: u32,
    /// Whether a decimal value has fixed the scale.
    seen_fraction: bool,
    /// Exact integer/decimal sum (valid when `!is_float`).
    exact: i128,
    /// Floating sum (valid when `is_float`).
    float: f64,
    /// Whether the sum has degraded to floating point.
    is_float: bool,
    /// Multiset of contributing values for `MIN`/`MAX`, keyed by canonical bytes.
    values: BTreeMap<Vec<u8>, (Value, u64)>,
}

impl AggState {
    /// A fresh, empty accumulator for `kind`.
    pub fn new(kind: AggKind) -> Self {
        AggState {
            kind,
            rows: 0,
            count: 0,
            positive: false,
            scale: 0,
            seen_fraction: false,
            exact: 0,
            float: 0.0,
            is_float: false,
            values: BTreeMap::new(),
        }
    }

    /// The aggregate kind.
    pub fn kind(&self) -> AggKind {
        self.kind
    }

    /// The contributing row count (`COUNT`).
    pub fn rows(&self) -> i64 {
        self.rows
    }

    /// Whether the aggregate has no contributions.
    pub fn is_empty(&self) -> bool {
        match self.kind {
            AggKind::Count => self.rows == 0,
            AggKind::Sum => !self.positive,
            AggKind::Min | AggKind::Max => self.count == 0,
        }
    }

    /// Add one contribution. For `COUNT` the value is ignored; for the others a
    /// `None`/`NULL` value is skipped (SQL aggregate semantics).
    pub fn add(&mut self, value: Option<&Value>) -> Result<()> {
        match self.kind {
            AggKind::Count => {
                self.rows += 1;
                Ok(())
            }
            AggKind::Sum => match non_null(value) {
                Some(v) => self.sum(v, 1),
                None => Ok(()),
            },
            AggKind::Min | AggKind::Max => match non_null(value) {
                Some(v) => self.extremum_add(v),
                None => Ok(()),
            },
        }
    }

    /// Remove one contribution (the inverse of [`AggState::add`]).
    pub fn remove(&mut self, value: Option<&Value>) -> Result<()> {
        match self.kind {
            AggKind::Count => {
                self.rows -= 1;
                Ok(())
            }
            AggKind::Sum => match non_null(value) {
                Some(v) => self.sum(v, -1),
                None => Ok(()),
            },
            AggKind::Min | AggKind::Max => match non_null(value) {
                Some(v) => self.extremum_remove(v),
                None => Ok(()),
            },
        }
    }

    /// The current aggregate result (`NULL` when there are no contributions).
    pub fn result(&self) -> Value {
        match self.kind {
            AggKind::Count => Value::Int(self.rows),
            AggKind::Sum => {
                if !self.positive {
                    Value::Null
                } else if self.is_float {
                    Value::Float(self.float)
                } else if self.seen_fraction {
                    Value::Decimal {
                        scale: self.scale,
                        unscaled: self.exact,
                    }
                } else if (i64::MIN as i128..=i64::MAX as i128).contains(&self.exact) {
                    Value::Int(self.exact as i64)
                } else {
                    Value::Float(self.exact as f64)
                }
            }
            AggKind::Min => self
                .values
                .iter()
                .next()
                .map(|(_, (v, _))| v.clone())
                .unwrap_or(Value::Null),
            AggKind::Max => self
                .values
                .iter()
                .next_back()
                .map(|(_, (v, _))| v.clone())
                .unwrap_or(Value::Null),
        }
    }

    /// Encode to durable bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.kind.tag());
        w.i64(self.rows);
        w.varint(self.count);
        w.bool(self.positive);
        w.u32(self.scale);
        w.bool(self.seen_fraction);
        w.bytes(&self.exact.to_le_bytes());
        w.u64(self.float.to_bits());
        w.bool(self.is_float);
        w.varint(self.values.len() as u64);
        for (key, (value, n)) in &self.values {
            w.bytes(key);
            w.value(value);
            w.varint(*n);
        }
        w.buf
    }

    /// Decode durable bytes produced by [`AggState::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let kind = AggKind::from_tag(r.u8()?)?;
        let rows = r.i64()?;
        let count = r.varint()?;
        let positive = r.bool()?;
        let scale = r.u32()?;
        let seen_fraction = r.bool()?;
        let exact_bytes = r.bytes()?;
        if exact_bytes.len() != 16 {
            return Err(Error::Corrupt("aggregate sum is not i128".into()));
        }
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&exact_bytes);
        let exact = i128::from_le_bytes(arr);
        let float = f64::from_bits(r.u64()?);
        let is_float = r.bool()?;
        let n = r.varint()? as usize;
        let mut values = BTreeMap::new();
        for _ in 0..n {
            let key = r.bytes()?;
            let value = r.value()?;
            let count = r.varint()?;
            values.insert(key, (value, count));
        }
        r.finish()?;
        Ok(AggState {
            kind,
            rows,
            count,
            positive,
            scale,
            seen_fraction,
            exact,
            float,
            is_float,
            values,
        })
    }

    fn sum(&mut self, value: &Value, sign: i128) -> Result<()> {
        match value {
            Value::Int(i) => self.add_int(*i, sign),
            Value::Decimal { scale, unscaled } => self.add_decimal(*scale, *unscaled, sign),
            Value::Float(f) => {
                self.promote_to_float();
                self.float += f * (sign as f64);
                self.positive = true;
            }
            other => {
                return Err(Error::Unsupported(format!(
                    "SUM requires a numeric value, got type tag {:#x}",
                    other.type_tag()
                )))
            }
        }
        Ok(())
    }

    fn add_int(&mut self, i: i64, sign: i128) {
        if self.is_float {
            self.float += (i as f64) * (sign as f64);
            self.positive = true;
            return;
        }
        let term = pow10(self.scale)
            .and_then(|f| (i as i128).checked_mul(f))
            .and_then(|t| t.checked_mul(sign))
            .and_then(|t| self.exact.checked_add(t));
        match term {
            Some(s) => {
                self.exact = s;
                self.positive = true;
            }
            None => {
                self.promote_to_float();
                self.float += (i as f64) * (sign as f64);
                self.positive = true;
            }
        }
    }

    fn add_decimal(&mut self, scale: u32, unscaled: i128, sign: i128) {
        if self.is_float {
            self.float += exact_to_f64(unscaled, scale) * (sign as f64);
            self.positive = true;
            return;
        }
        let applied = if !self.seen_fraction {
            // The exact sum is still integral (scale 0); rescale it to `scale`.
            match pow10(scale) {
                Some(f) => self
                    .exact
                    .checked_mul(f)
                    .and_then(|s| unscaled.checked_mul(sign).and_then(|u| s.checked_add(u)))
                    .map(|s| {
                        self.exact = s;
                        self.scale = scale;
                        self.seen_fraction = true;
                    }),
                None => None,
            }
        } else if scale == self.scale {
            unscaled
                .checked_mul(sign)
                .and_then(|u| self.exact.checked_add(u))
                .map(|s| self.exact = s)
        } else {
            None
        };
        match applied {
            Some(()) => self.positive = true,
            None => {
                self.promote_to_float();
                self.float += exact_to_f64(unscaled, scale) * (sign as f64);
                self.positive = true;
            }
        }
    }

    /// Convert the exact sum to floating point once, folding in `exact`.
    fn promote_to_float(&mut self) {
        if !self.is_float {
            self.float += exact_to_f64(self.exact, self.scale);
            self.is_float = true;
        }
    }

    fn extremum_add(&mut self, value: &Value) -> Result<()> {
        let key = encode_value(value)?;
        let entry = self.values.entry(key).or_insert_with(|| (value.clone(), 0));
        entry.1 += 1;
        self.count += 1;
        Ok(())
    }

    fn extremum_remove(&mut self, value: &Value) -> Result<()> {
        let key = encode_value(value)?;
        if let Some(entry) = self.values.get_mut(&key) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                self.values.remove(&key);
            }
            self.count = self.count.saturating_sub(1);
        }
        Ok(())
    }
}

/// `Some(value)` unless the value is `None` or `NULL`.
fn non_null(value: Option<&Value>) -> Option<&Value> {
    match value {
        None | Some(Value::Null) => None,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_tracks_rows() {
        let mut s = AggState::new(AggKind::Count);
        s.add(None).unwrap();
        s.add(Some(&Value::Null)).unwrap();
        s.add(Some(&Value::Int(5))).unwrap();
        assert_eq!(s.result(), Value::Int(3));
        s.remove(Some(&Value::Int(5))).unwrap();
        assert_eq!(s.result(), Value::Int(2));
    }

    #[test]
    fn sum_is_exact_for_integers_and_decimals() {
        let mut s = AggState::new(AggKind::Sum);
        s.add(Some(&Value::Int(10))).unwrap();
        s.add(Some(&Value::Int(5))).unwrap();
        assert_eq!(s.result(), Value::Int(15));
        s.add(Some(&Value::Null)).unwrap(); // skipped
        s.add(Some(&Value::Decimal {
            scale: 2,
            unscaled: 250,
        }))
        .unwrap();
        assert_eq!(
            s.result(),
            Value::Decimal {
                scale: 2,
                unscaled: 1750,
            }
        );
        s.remove(Some(&Value::Int(5))).unwrap();
        assert_eq!(
            s.result(),
            Value::Decimal {
                scale: 2,
                unscaled: 1250,
            }
        );
    }

    #[test]
    fn sum_degrades_to_float_on_mixed_scales() {
        let mut s = AggState::new(AggKind::Sum);
        s.add(Some(&Value::Decimal {
            scale: 2,
            unscaled: 150,
        }))
        .unwrap();
        s.add(Some(&Value::Float(0.5))).unwrap();
        match s.result() {
            Value::Float(f) => assert!((f - 2.0).abs() < 1e-9),
            other => panic!("expected float, got {other:?}"),
        }
    }

    #[test]
    fn min_max_recover_new_extremum_after_deletion() {
        let mut s = AggState::new(AggKind::Min);
        for v in [5i64, 3, 9, 3] {
            s.add(Some(&Value::Int(v))).unwrap();
        }
        assert_eq!(s.result(), Value::Int(3));
        // Delete one of the two 3s: still the min.
        s.remove(Some(&Value::Int(3))).unwrap();
        assert_eq!(s.result(), Value::Int(3));
        // Delete the last 3: the min advances to 5 (no stale value).
        s.remove(Some(&Value::Int(3))).unwrap();
        assert_eq!(s.result(), Value::Int(5));
    }

    #[test]
    fn max_empty_is_null_and_roundtrips() {
        let mut s = AggState::new(AggKind::Max);
        assert_eq!(s.result(), Value::Null);
        // MIN/MAX order via the canonical `encode_value` bytes, so every
        // encodable value type is admissible; here we track an integer max.
        for v in [7i64, 3, 9] {
            s.add(Some(&Value::Int(v))).unwrap();
        }
        let bytes = s.encode();
        let back = AggState::decode(&bytes).unwrap();
        assert_eq!(back.result(), Value::Int(9));
    }

    #[test]
    fn accumulator_state_roundtrips() {
        let mut s = AggState::new(AggKind::Sum);
        s.add(Some(&Value::Int(1))).unwrap();
        s.add(Some(&Value::Int(2))).unwrap();
        let bytes = s.encode();
        let back = AggState::decode(&bytes).unwrap();
        assert_eq!(back.result(), Value::Int(3));
        assert_eq!(back.kind(), AggKind::Sum);
    }
}
