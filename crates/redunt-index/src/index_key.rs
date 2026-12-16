//! Canonical, order-preserving index-key codec (ADR-004 IDX-1, `indexing.md` §3.1).
//!
//! Contract (ADR-004 §3, `indexing.md` §3.1): for indexable values `a`, `b`,
//! `a < b` in natural order **iff** `encode(a)` is byte-lexicographically less
//! than `encode(b)`, and encoding equality coincides with value equality. A
//! composite key is the byte concatenation of its components, so a leftmost
//! prefix of components is an order-preserving prefix of the key.
//!
//! ## Component layout
//!
//! ```text
//! component = header(1B) || payload
//!   header  = type_tag(7 bits) | direction_bit(0x80 = descending)
//!   payload = order-preserving encoding of the value
//! ```
//!
//! Fixed-width types (Bool/Int/Float/Decimal/Uuid/Timestamp) are self-delimiting
//! by width. Variable-width types (String/Bytes) escape `0x00` as `0x00 0xff` and
//! terminate with `0x00 0x00`, so no component can absorb the next one (the
//! tuple-encoding prefix problem). A descending component's payload bytes are
//! bitwise complemented, reversing ordering within its value type.
//!
//! ## Known limitations (Phase 0)
//!
//! - JSON is intentionally **not** indexable (ADR-004 IDX-7); [`write_component`]
//!   returns [`Error::UnsupportedType`] rather than encoding it.
//! - `Decimal` orders correctly only when every indexed value shares the same
//!   `scale`; the encoding is `(scale, unscaled)` so mixed scales are ordered
//!   deterministically but not numerically total. Documented, not silently wrong.

use uuid::Uuid;

use redunt_core::Value;

use crate::error::{Error, Result};

/// Direction bit in a component header; set means descending.
const DIR_DESC: u8 = 0x80;
/// Var-length terminator first byte; the second byte distinguishes terminator
/// (`0x00 0x00`) from an escaped literal NUL (`0x00 0xff`).
const TERM: u8 = 0x00;
const ESC_NULL: u8 = 0xff;

/// Sort direction for one key component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Natural ascending order.
    Ascending,
    /// Reversed order (payload bytes complemented).
    Descending,
}

fn tag_for(value: &Value) -> Result<u8> {
    Ok(match value {
        Value::Json(_) => {
            return Err(Error::UnsupportedType(
                "json is not indexable in Phase 0 (ADR-004 IDX-7)".into(),
            ))
        }
        other => other.type_tag(),
    })
}

/// IEEE-754 total-order transform (`-NaN < -inf < … < -0 < +0 < … < +inf < +NaN`).
fn float_key(f: f64) -> u64 {
    let bits = f.to_bits();
    if bits & (1u64 << 63) != 0 {
        !bits
    } else {
        bits ^ (1u64 << 63)
    }
}

/// Inverse of [`float_key`].
fn inv_float(key: u64) -> f64 {
    let bits = if key & (1u64 << 63) != 0 {
        key ^ (1u64 << 63)
    } else {
        !key
    };
    f64::from_bits(bits)
}

/// Sign-flip big-endian encoding of a signed integer (negatives sort first).
fn signed_key(v: i64) -> [u8; 8] {
    ((v as u64) ^ (1u64 << 63)).to_be_bytes()
}

/// Escape and terminate a variable-length payload so it cannot absorb the next
/// component (the tuple-encoding prefix problem).
fn write_escaped(out: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
        if b == TERM {
            out.push(TERM);
            out.push(ESC_NULL);
        } else {
            out.push(b);
        }
    }
    out.push(TERM);
    out.push(TERM);
}

/// Append the order-preserving payload for one value (no header, no direction).
fn write_payload(out: &mut Vec<u8>, value: &Value) -> Result<()> {
    match value {
        Value::Null => {}
        Value::Bool(b) => out.push(u8::from(*b)),
        Value::Int(i) => out.extend_from_slice(&signed_key(*i)),
        Value::Float(f) => out.extend_from_slice(&float_key(*f).to_be_bytes()),
        Value::Decimal { scale, unscaled } => {
            out.extend_from_slice(&scale.to_be_bytes());
            let keyed = (*unscaled as u128) ^ (1u128 << 127);
            out.extend_from_slice(&keyed.to_be_bytes());
        }
        Value::String(s) => write_escaped(out, s.as_bytes()),
        Value::Bytes(b) => write_escaped(out, b),
        Value::Uuid(u) => out.extend_from_slice(u.as_bytes()),
        Value::Timestamp(t) => out.extend_from_slice(&signed_key(*t)),
        Value::Json(_) => {
            return Err(Error::UnsupportedType(
                "json is not indexable in Phase 0 (ADR-004 IDX-7)".into(),
            ))
        }
    }
    Ok(())
}

/// Append one key component: `header(1B) || payload`, complemented per `dir`.
pub fn write_component(out: &mut Vec<u8>, value: &Value, dir: Direction) -> Result<()> {
    let tag = tag_for(value)?;
    let header = tag
        | if dir == Direction::Descending {
            DIR_DESC
        } else {
            0
        };
    out.push(header);
    let start = out.len();
    write_payload(out, value)?;
    if dir == Direction::Descending {
        for b in &mut out[start..] {
            *b = !*b;
        }
    }
    Ok(())
}

/// Encode a single value as a standalone one-component key.
pub fn encode_value(value: &Value) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    write_component(&mut buf, value, Direction::Ascending)?;
    Ok(buf)
}

/// A composite index key: an ordered concatenation of value components.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexKey {
    bytes: Vec<u8>,
}

impl IndexKey {
    /// An empty composite key.
    pub fn new() -> Self {
        IndexKey { bytes: Vec::new() }
    }

    /// Append an ascending component.
    pub fn push(&mut self, value: &Value) -> Result<&mut Self> {
        self.push_dir(value, Direction::Ascending)
    }

    /// Append a component with an explicit direction.
    pub fn push_dir(&mut self, value: &Value, dir: Direction) -> Result<&mut Self> {
        write_component(&mut self.bytes, value, dir)?;
        Ok(self)
    }

    /// The encoded bytes backing this key.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume the key, yielding its encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Whether the key has no components.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Number of encoded bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Decode this key back into its `(value, direction)` components.
    pub fn components(&self) -> Result<Vec<(Value, Direction)>> {
        decode_components(&self.bytes)
    }
}

/// A byte reader that transparently un-complements descending payloads.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    inv: bool,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8], pos: usize, inv: bool) -> Self {
        Reader { buf, pos, inv }
    }

    fn byte(&mut self) -> Result<u8> {
        let b = self
            .buf
            .get(self.pos)
            .copied()
            .ok_or(Error::InvalidKey(format!(
                "truncated index key at offset {}",
                self.pos
            )))?;
        self.pos += 1;
        Ok(if self.inv { !b } else { b })
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        let end = self.pos + N;
        if end > self.buf.len() {
            return Err(Error::InvalidKey(format!(
                "truncated index key at offset {}",
                self.pos
            )));
        }
        let mut out = [0u8; N];
        for (dst, src) in out.iter_mut().zip(&self.buf[self.pos..end]) {
            *dst = if self.inv { !*src } else { *src };
        }
        self.pos = end;
        Ok(out)
    }
}

/// Read a var-length escaped payload until its terminator.
fn read_escaped(r: &mut Reader<'_>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let b = r.byte()?;
        if b == TERM {
            match r.byte()? {
                TERM => break,
                ESC_NULL => out.push(0x00),
                other => {
                    return Err(Error::InvalidKey(format!("bad escape byte {other:#04x}")));
                }
            }
        } else {
            out.push(b);
        }
    }
    Ok(out)
}

/// Decode a composite key into its components. Used by tests and by callers that
/// need to inspect a scanned key; corrupted/unknown keys fail loudly.
pub fn decode_components(bytes: &[u8]) -> Result<Vec<(Value, Direction)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let header = bytes[pos];
        pos += 1;
        let inv = header & DIR_DESC != 0;
        let tag = header & 0x7f;
        let mut r = Reader::new(bytes, pos, inv);
        let value = match tag {
            0x00 => Value::Null,
            0x01 => Value::Bool(r.byte()? != 0),
            0x02 => Value::Int(((u64::from_be_bytes(r.fixed::<8>()?)) ^ (1u64 << 63)) as i64),
            0x03 => Value::Float(inv_float(u64::from_be_bytes(r.fixed::<8>()?))),
            0x04 => {
                let scale = u32::from_be_bytes(r.fixed::<4>()?);
                let unscaled = ((u128::from_be_bytes(r.fixed::<16>()?)) ^ (1u128 << 127)) as i128;
                Value::Decimal { scale, unscaled }
            }
            0x05 => Value::String(String::from_utf8(read_escaped(&mut r)?).map_err(|e| {
                Error::InvalidKey(format!("invalid utf-8 in string component: {e}"))
            })?),
            0x06 => Value::Bytes(read_escaped(&mut r)?),
            0x07 => Value::Uuid(Uuid::from_bytes(r.fixed::<16>()?)),
            0x08 => Value::Timestamp(((u64::from_be_bytes(r.fixed::<8>()?)) ^ (1u64 << 63)) as i64),
            other => {
                return Err(Error::InvalidKey(format!(
                    "unknown index component tag {other:#04x}"
                )))
            }
        };
        out.push((
            value,
            if inv {
                Direction::Descending
            } else {
                Direction::Ascending
            },
        ));
        pos = r.pos;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn roundtrip_every_indexable_type() {
        let cases = vec![
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(-42),
            Value::Int(i64::MAX),
            Value::Int(i64::MIN),
            Value::Float(-3.5),
            Value::Float(0.0),
            Value::Decimal {
                scale: 2,
                unscaled: -12345,
            },
            Value::String("hello".into()),
            Value::String("".into()),
            Value::String("with\0nul".into()),
            Value::Bytes(vec![0, 1, 2, 255]),
            Value::Uuid(Uuid::nil()),
            Value::Timestamp(1_767_000_000_000_000),
            Value::Timestamp(-1),
        ];
        for v in cases {
            let key = IndexKey {
                bytes: encode_value(&v).unwrap(),
            };
            let decoded = key.components().unwrap();
            assert_eq!(
                decoded,
                vec![(v.clone(), Direction::Ascending)],
                "value {v:?}"
            );
        }
    }

    #[test]
    fn json_is_rejected() {
        let err = encode_value(&Value::Json(serde_json::json!({"a": 1})));
        assert!(matches!(err, Err(Error::UnsupportedType(_))));
    }

    #[test]
    fn composite_is_prefix_of_longer_composite() {
        let mut short = IndexKey::new();
        short.push(&Value::String("a".into())).unwrap();
        let mut long = IndexKey::new();
        long.push(&Value::String("a".into())).unwrap();
        long.push(&Value::String("b".into())).unwrap();
        assert!(short.as_bytes() < long.as_bytes());
        // And the single-element key must not collide with the two-element key.
        assert_ne!(short.as_bytes(), long.as_bytes());
    }

    #[test]
    fn embedded_nul_does_not_corrupt_composite() {
        // ["a\0"] must not equal ["a", <empty string>] or ["a", null].
        let mut k1 = IndexKey::new();
        k1.push(&Value::String("a\0".into())).unwrap();
        let mut k2 = IndexKey::new();
        k2.push(&Value::String("a".into())).unwrap();
        k2.push(&Value::String("".into())).unwrap();
        let mut k3 = IndexKey::new();
        k3.push(&Value::String("a".into())).unwrap();
        k3.push(&Value::Null).unwrap();
        assert_ne!(k1.as_bytes(), k2.as_bytes());
        assert_ne!(k1.as_bytes(), k3.as_bytes());
        assert_ne!(k2.as_bytes(), k3.as_bytes());
    }

    #[test]
    fn descending_reverses_within_type() {
        let asc_a = encode_value(&Value::Int(1)).unwrap();
        let asc_b = encode_value(&Value::Int(2)).unwrap();
        assert!(asc_a < asc_b);
        let mut desc_a = Vec::new();
        write_component(&mut desc_a, &Value::Int(1), Direction::Descending).unwrap();
        let mut desc_b = Vec::new();
        write_component(&mut desc_b, &Value::Int(2), Direction::Descending).unwrap();
        assert!(desc_a > desc_b, "descending must reverse ordering");
        // And it round-trips.
        assert_eq!(
            decode_components(&desc_a).unwrap(),
            vec![(Value::Int(1), Direction::Descending)]
        );
    }

    proptest! {
        #[test]
        fn int_encoding_is_order_preserving(a: i64, b: i64) {
            let ka = encode_value(&Value::Int(a)).unwrap();
            let kb = encode_value(&Value::Int(b)).unwrap();
            prop_assert_eq!(a.cmp(&b), ka.cmp(&kb));
        }

        #[test]
        fn timestamp_encoding_is_order_preserving(a: i64, b: i64) {
            let ka = encode_value(&Value::Timestamp(a)).unwrap();
            let kb = encode_value(&Value::Timestamp(b)).unwrap();
            prop_assert_eq!(a.cmp(&b), ka.cmp(&kb));
        }

        #[test]
        fn string_encoding_is_order_preserving(a: String, b: String) {
            let ka = encode_value(&Value::String(a.clone())).unwrap();
            let kb = encode_value(&Value::String(b.clone())).unwrap();
            prop_assert_eq!(a.cmp(&b), ka.cmp(&kb));
        }

        #[test]
        fn uuid_encoding_is_order_preserving(a: [u8; 16], b: [u8; 16]) {
            let ka = encode_value(&Value::Uuid(Uuid::from_bytes(a))).unwrap();
            let kb = encode_value(&Value::Uuid(Uuid::from_bytes(b))).unwrap();
            prop_assert_eq!(a.cmp(&b), ka.cmp(&kb));
        }

        #[test]
        fn float_encoding_is_total_order(a: f64, b: f64) {
            let ka = encode_value(&Value::Float(a)).unwrap();
            let kb = encode_value(&Value::Float(b)).unwrap();
            prop_assert_eq!(a.total_cmp(&b), ka.cmp(&kb));
        }

        #[test]
        fn composite_prefix_property(a: String, b: String) {
            let mut one = IndexKey::new();
            one.push(&Value::String(a.clone())).unwrap();
            let mut two = IndexKey::new();
            two.push(&Value::String(a)).unwrap();
            two.push(&Value::String(b)).unwrap();
            prop_assert!(one.as_bytes() <= two.as_bytes());
        }
    }
}
