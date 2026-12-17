//! The typed field value model (ADR-003 §4.2).
//!
//! [`Value`] is the logical union of the record-format type tags. JSON is a
//! *bounded field type* here, never the record container (`PLAN.md` §14).

use serde_json::Value as Json;
use uuid::Uuid;

/// A single typed field value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// SQL `NULL`.
    Null,
    /// Boolean.
    Bool(bool),
    /// 64-bit signed integer.
    Int(i64),
    /// 64-bit IEEE-754 float.
    Float(f64),
    /// Fixed-point decimal: `unscaled * 10^(-scale)`.
    Decimal {
        /// Number of decimal digits after the point.
        scale: u32,
        /// The unscaled mantissa.
        unscaled: i128,
    },
    /// UTF-8 text.
    String(String),
    /// Raw bytes.
    Bytes(Vec<u8>),
    /// 128-bit UUID.
    Uuid(Uuid),
    /// Microseconds since the Unix epoch.
    Timestamp(i64),
    /// Bounded JSON document (`JSON(n)`).
    Json(Json),
}

impl Value {
    /// The format-v1 type tag for this value (`record-format.md` §4.2).
    pub fn type_tag(&self) -> u8 {
        match self {
            Value::Null => 0x00,
            Value::Bool(_) => 0x01,
            Value::Int(_) => 0x02,
            Value::Float(_) => 0x03,
            Value::Decimal { .. } => 0x04,
            Value::String(_) => 0x05,
            Value::Bytes(_) => 0x06,
            Value::Uuid(_) => 0x07,
            Value::Timestamp(_) => 0x08,
            Value::Json(_) => 0x09,
        }
    }

    /// Whether this value's payload is length-prefixed on the wire.
    pub fn is_variable_length(&self) -> bool {
        matches!(
            self,
            Value::Null | Value::String(_) | Value::Bytes(_) | Value::Json(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_tags_match_spec() {
        assert_eq!(Value::Null.type_tag(), 0x00);
        assert_eq!(Value::Bool(true).type_tag(), 0x01);
        assert_eq!(Value::Int(0).type_tag(), 0x02);
        assert_eq!(Value::Float(0.0).type_tag(), 0x03);
        assert_eq!(
            Value::Decimal {
                scale: 0,
                unscaled: 0
            }
            .type_tag(),
            0x04
        );
        assert_eq!(Value::String(String::new()).type_tag(), 0x05);
        assert_eq!(Value::Bytes(Vec::new()).type_tag(), 0x06);
        assert_eq!(Value::Uuid(Uuid::nil()).type_tag(), 0x07);
        assert_eq!(Value::Timestamp(0).type_tag(), 0x08);
        assert_eq!(Value::Json(Json::Null).type_tag(), 0x09);
    }
}
