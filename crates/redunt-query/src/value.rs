//! A total order over [`Value`], and the small arithmetic helpers the aggregate
//! and expression evaluators need.
//!
//! ## Ordering contract
//!
//! [`cmp_values`] gives a **total** order over every [`Value`] variant, matching
//! the canonical index order (`redunt_index::index_key`): values of different types
//! are ordered by their format type tag first (so `Int` before `String`, `Null`
//! first of all), and same-type values compare by their natural order. This is the
//! order the executor uses for `ORDER BY`, keyset cursors, and `MIN`/`MAX`, so a
//! sort and an index scan agree exactly.
//!
//! `Float` uses `total_cmp` (so `-0 < +0` and `NaN` is ordered, never "unordered").
//! `Decimal` is compared by aligning scales (exact when the product fits `i128`,
//! otherwise via `f64` — documented, not silently wrong). `Json` is compared by its
//! canonical string form, purely for determinism (`Json` is not indexable).

use std::cmp::Ordering;

use redunt_core::Value;

/// The type-rank of a value (`record-format.md` §4.2 tags). Different ranks sort by
/// this; equal ranks fall through to the natural order within the type.
pub fn rank(v: &Value) -> u8 {
    v.type_tag()
}

/// A **total** order over all values (see the module contract).
pub fn cmp_values(a: &Value, b: &Value) -> Ordering {
    let (ra, rb) = (rank(a), rank(b));
    if ra != rb {
        return ra.cmp(&rb);
    }
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Float(x), Value::Float(y)) => x.total_cmp(y),
        (
            Value::Decimal {
                scale: sa,
                unscaled: ua,
            },
            Value::Decimal {
                scale: sb,
                unscaled: ub,
            },
        ) => cmp_decimal(*sa, *ua, *sb, *ub),
        (Value::String(x), Value::String(y)) => x.cmp(y),
        (Value::Bytes(x), Value::Bytes(y)) => x.cmp(y),
        (Value::Uuid(x), Value::Uuid(y)) => x.as_bytes().cmp(y.as_bytes()),
        (Value::Timestamp(x), Value::Timestamp(y)) => x.cmp(y),
        (Value::Json(x), Value::Json(y)) => x.to_string().cmp(&y.to_string()),
        // Unreachable: equal ranks imply equal variants (see `Value::type_tag`).
        _ => Ordering::Equal,
    }
}

/// `10^n` as an `i128` (saturating; used only for scale alignment).
fn pow10(n: u32) -> i128 {
    (0..n).fold(1i128, |acc, _| acc.saturating_mul(10))
}

/// Compare two scaled decimals by aligning them to a common scale.
fn cmp_decimal(sa: u32, ua: i128, sb: u32, ub: i128) -> Ordering {
    if sa == sb {
        return ua.cmp(&ub);
    }
    let target = sa.max(sb);
    let fa = ua.checked_mul(pow10(target - sa));
    let fb = ub.checked_mul(pow10(target - sb));
    match (fa, fb) {
        (Some(x), Some(y)) => x.cmp(&y),
        // Overflow aligning scales: fall back to `f64` (documented degradation).
        _ => {
            let fa = (ua as f64) * 10f64.powi((target - sa) as i32);
            let fb = (ub as f64) * 10f64.powi((target - sb) as i32);
            fa.total_cmp(&fb)
        }
    }
}

/// The numeric magnitude of a value as an `f64`, if it is numeric.
///
/// Used only where a value must be forced to floating point (mixed-type `SUM`);
/// integer/decimal sums are computed exactly without it.
pub fn numeric_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Decimal { scale, unscaled } => Some((*unscaled as f64) / 10f64.powi(*scale as i32)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn null_sorts_first() {
        assert_eq!(
            cmp_values(&Value::Null, &Value::Int(i64::MIN)),
            Ordering::Less
        );
        assert_eq!(
            cmp_values(&Value::Int(i64::MAX), &Value::Null),
            Ordering::Greater
        );
    }

    #[test]
    fn cross_type_order_matches_tag_order() {
        // Int (tag 2) < Float (3) < Decimal (4) < String (5).
        assert_eq!(
            cmp_values(&Value::Int(9), &Value::Float(-9.0)),
            Ordering::Less
        );
        assert_eq!(
            cmp_values(&Value::Float(9.0), &Value::String(String::new())),
            Ordering::Less
        );
    }

    #[test]
    fn float_total_order_handles_nan_and_zero() {
        assert_eq!(
            cmp_values(&Value::Float(-0.0), &Value::Float(0.0)),
            Ordering::Less
        );
        assert_eq!(
            cmp_values(&Value::Float(f64::NAN), &Value::Float(f64::INFINITY)),
            Ordering::Greater
        );
    }

    #[test]
    fn decimals_align_scales() {
        // 1.5 (scale 1, unscaled 15) == 1.50 (scale 2, unscaled 150).
        let a = Value::Decimal {
            scale: 1,
            unscaled: 15,
        };
        let b = Value::Decimal {
            scale: 2,
            unscaled: 150,
        };
        assert_eq!(cmp_values(&a, &b), Ordering::Equal);
        let c = Value::Decimal {
            scale: 2,
            unscaled: 151,
        };
        assert_eq!(cmp_values(&a, &c), Ordering::Less);
    }

    #[test]
    fn uuid_and_timestamp_use_natural_order() {
        assert_eq!(
            cmp_values(
                &Value::Uuid(Uuid::from_bytes([1; 16])),
                &Value::Uuid(Uuid::from_bytes([2; 16]))
            ),
            Ordering::Less
        );
        assert_eq!(
            cmp_values(&Value::Timestamp(1), &Value::Timestamp(2)),
            Ordering::Less
        );
    }
}
