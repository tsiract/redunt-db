//! A compact, typed binary codec for the durable projection catalog.
//!
//! The catalog's primary schema representation is **not** free-form JSON: every
//! projection definition is stored as bytes produced by this module from strict
//! Rust types ([`crate::definition`]). The single `Value` payload uses the same
//! format-v1 tag layout as the record format (`record-format.md` §4.2), so a
//! literal in a projection expression round-trips identically to a stored field.

use redunt_core::codec::{
    read_bytes, read_uvarint, read_uvarint128, unzigzag_i128, unzigzag_i64, write_uvarint,
    write_uvarint128, zigzag_i128, zigzag_i64,
};
use redunt_core::Value;

use crate::error::{Error, Result};

/// A growable byte writer with typed appends.
#[derive(Default)]
pub struct Writer {
    /// The accumulated bytes.
    pub buf: Vec<u8>,
}

impl Writer {
    /// An empty writer.
    pub fn new() -> Self {
        Writer { buf: Vec::new() }
    }

    /// Append a single byte.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Append a boolean as one byte.
    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    /// Append a little-endian `u32`.
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Append a little-endian `u64`.
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Append a little-endian `i64`.
    pub fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Append an unsigned LEB128 varint.
    pub fn varint(&mut self, v: u64) {
        write_uvarint(&mut self.buf, v);
    }

    /// Append a length-prefixed UTF-8 string.
    pub fn str(&mut self, s: &str) {
        write_uvarint(&mut self.buf, s.len() as u64);
        self.buf.extend_from_slice(s.as_bytes());
    }

    /// Append a length-prefixed byte string.
    pub fn bytes(&mut self, b: &[u8]) {
        write_uvarint(&mut self.buf, b.len() as u64);
        self.buf.extend_from_slice(b);
    }

    /// Append a typed [`Value`] in the record-format v1 tag layout.
    pub fn value(&mut self, v: &Value) {
        self.buf.push(v.type_tag());
        match v {
            Value::Null => write_uvarint(&mut self.buf, 0),
            Value::Bool(b) => self.buf.push(u8::from(*b)),
            Value::Int(i) => write_uvarint(&mut self.buf, zigzag_i64(*i)),
            Value::Float(f) => self.buf.extend_from_slice(&f.to_le_bytes()),
            Value::Decimal { scale, unscaled } => {
                write_uvarint(&mut self.buf, u64::from(*scale));
                write_uvarint128(&mut self.buf, zigzag_i128(*unscaled));
            }
            Value::String(s) => self.str(s),
            Value::Bytes(b) => self.bytes(b),
            Value::Uuid(u) => self.buf.extend_from_slice(u.as_bytes()),
            Value::Timestamp(m) => write_uvarint(&mut self.buf, zigzag_i64(*m)),
            Value::Json(j) => {
                let text = serde_json_bytes(j);
                self.bytes(&text);
            }
        }
    }
}

/// Serialize a JSON value deterministically (unreachable paths yield `null`).
fn serde_json_bytes(j: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(j).unwrap_or_else(|_| b"null".to_vec())
}

/// A bounded byte reader with typed reads.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `buf` positioned at the start.
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// Read one byte.
    pub fn u8(&mut self) -> Result<u8> {
        Ok(read_bytes(self.buf, &mut self.pos, 1)?[0])
    }

    /// Read one boolean byte.
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    /// Read a little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32> {
        let mut a = [0u8; 4];
        a.copy_from_slice(read_bytes(self.buf, &mut self.pos, 4)?);
        Ok(u32::from_le_bytes(a))
    }

    /// Read a little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64> {
        let mut a = [0u8; 8];
        a.copy_from_slice(read_bytes(self.buf, &mut self.pos, 8)?);
        Ok(u64::from_le_bytes(a))
    }

    /// Read a little-endian `i64`.
    pub fn i64(&mut self) -> Result<i64> {
        let mut a = [0u8; 8];
        a.copy_from_slice(read_bytes(self.buf, &mut self.pos, 8)?);
        Ok(i64::from_le_bytes(a))
    }

    /// Read an unsigned LEB128 varint.
    pub fn varint(&mut self) -> Result<u64> {
        Ok(read_uvarint(self.buf, &mut self.pos)?)
    }

    /// Read a length-prefixed UTF-8 string.
    pub fn string(&mut self) -> Result<String> {
        let len = self.varint()? as usize;
        let raw = read_bytes(self.buf, &mut self.pos, len)?.to_vec();
        Ok(String::from_utf8(raw).map_err(|e| Error::Corrupt(e.to_string()))?)
    }

    /// Read a length-prefixed byte string.
    pub fn bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.varint()? as usize;
        Ok(read_bytes(self.buf, &mut self.pos, len)?.to_vec())
    }

    /// Read a typed [`Value`].
    pub fn value(&mut self) -> Result<Value> {
        let tag = self.u8()?;
        match tag {
            0x00 => {
                let len = self.varint()?;
                if len != 0 {
                    return Err(Error::Corrupt(format!("Null declared length {len}")));
                }
                Ok(Value::Null)
            }
            0x01 => Ok(Value::Bool(self.bool()?)),
            0x02 => Ok(Value::Int(unzigzag_i64(self.varint()?))),
            0x03 => {
                let mut a = [0u8; 8];
                a.copy_from_slice(read_bytes(self.buf, &mut self.pos, 8)?);
                Ok(Value::Float(f64::from_le_bytes(a)))
            }
            0x04 => {
                let scale = self.varint()? as u32;
                let unscaled = unzigzag_i128(read_uvarint128(self.buf, &mut self.pos)?);
                Ok(Value::Decimal { scale, unscaled })
            }
            0x05 => Ok(Value::String(self.string()?)),
            0x06 => Ok(Value::Bytes(self.bytes()?)),
            0x07 => {
                let mut a = [0u8; 16];
                a.copy_from_slice(read_bytes(self.buf, &mut self.pos, 16)?);
                Ok(Value::Uuid(uuid::Uuid::from_bytes(a)))
            }
            0x08 => Ok(Value::Timestamp(unzigzag_i64(self.varint()?))),
            0x09 => {
                let raw = self.bytes()?;
                let j = serde_json::from_slice(&raw).map_err(|e| Error::Corrupt(e.to_string()))?;
                Ok(Value::Json(j))
            }
            other => Err(Error::Corrupt(format!("unknown value tag {other:#x}"))),
        }
    }

    /// Assert the reader consumed the entire buffer.
    pub fn finish(self) -> Result<()> {
        if self.pos != self.buf.len() {
            return Err(Error::Corrupt(format!(
                "trailing {} bytes after decode",
                self.buf.len() - self.pos
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_roundtrip() {
        let mut w = Writer::new();
        w.u8(7);
        w.bool(true);
        w.u32(0xdead_beef);
        w.u64(u64::MAX);
        w.i64(i64::MIN);
        w.varint(300);
        w.str("hello");
        w.bytes(&[1, 2, 3]);
        w.value(&Value::Decimal {
            scale: 2,
            unscaled: -12345,
        });
        w.value(&Value::String("x".into()));
        w.value(&Value::Null);
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.u8().unwrap(), 7);
        assert!(r.bool().unwrap());
        assert_eq!(r.u32().unwrap(), 0xdead_beef);
        assert_eq!(r.u64().unwrap(), u64::MAX);
        assert_eq!(r.i64().unwrap(), i64::MIN);
        assert_eq!(r.varint().unwrap(), 300);
        assert_eq!(r.string().unwrap(), "hello");
        assert_eq!(r.bytes().unwrap(), vec![1, 2, 3]);
        assert_eq!(
            r.value().unwrap(),
            Value::Decimal {
                scale: 2,
                unscaled: -12345
            }
        );
        assert_eq!(r.value().unwrap(), Value::String("x".into()));
        assert_eq!(r.value().unwrap(), Value::Null);
        r.finish().unwrap();
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut w = Writer::new();
        w.u32(1);
        w.u8(0);
        let r = Reader::new(&w.buf);
        assert!(r.finish().is_err());
    }
}
