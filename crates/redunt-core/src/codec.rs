//! Primitives for the compact binary record format (ADR-003).
//!
//! Unsigned LEB128 varints plus zigzag mapping for signed integers, exactly as
//! specified in `docs/plans/architecture/record-format.md` §5. These are the only
//! integer encodings used on the record wire; a fixed `u64` would waste 5–7 bytes
//! for the common small value.

use crate::error::{Error, Result};

/// Append an unsigned LEB128 varint.
pub fn write_uvarint(buf: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

/// Append an unsigned 128-bit LEB128 varint (used for `Decimal` unscaled values).
pub fn write_uvarint128(buf: &mut Vec<u8>, mut value: u128) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8> {
    if *pos >= buf.len() {
        return Err(Error::Truncated {
            offset: *pos,
            needed: 1,
            available: buf.len(),
        });
    }
    let byte = buf[*pos];
    *pos += 1;
    Ok(byte)
}

/// Read an unsigned LEB128 varint.
pub fn read_uvarint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        let byte = read_u8(buf, pos)?;
        if shift >= 64 {
            return Err(Error::InvalidVarint);
        }
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

/// Read an unsigned 128-bit LEB128 varint.
pub fn read_uvarint128(buf: &[u8], pos: &mut usize) -> Result<u128> {
    let mut result: u128 = 0;
    let mut shift: u32 = 0;
    loop {
        let byte = read_u8(buf, pos)?;
        if shift >= 128 {
            return Err(Error::InvalidVarint);
        }
        result |= u128::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

/// Borrow `len` bytes at `pos`, advancing `pos`.
pub fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8]> {
    let end = pos.checked_add(len).ok_or(Error::Truncated {
        offset: *pos,
        needed: len,
        available: buf.len(),
    })?;
    if end > buf.len() {
        return Err(Error::Truncated {
            offset: *pos,
            needed: len,
            available: buf.len(),
        });
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

/// Map a signed 64-bit integer to an unsigned value that preserves order
/// (`0, -1, 1, -2, 2, …` → `0, 1, 2, 3, 4, …`).
pub fn zigzag_i64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// Inverse of [`zigzag_i64`].
pub fn unzigzag_i64(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}

/// Map a signed 128-bit integer to an order-preserving unsigned value.
pub fn zigzag_i128(value: i128) -> u128 {
    ((value << 1) ^ (value >> 127)) as u128
}

/// Inverse of [`zigzag_i128`].
pub fn unzigzag_i128(value: u128) -> i128 {
    ((value >> 1) as i128) ^ -((value & 1) as i128)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uvarint_roundtrip_boundaries() {
        let cases = [0u64, 1, 127, 128, 300, 16384, u64::MAX];
        for &v in &cases {
            let mut buf = Vec::new();
            write_uvarint(&mut buf, v);
            let mut pos = 0;
            assert_eq!(read_uvarint(&buf, &mut pos).unwrap(), v);
            assert_eq!(pos, buf.len());
        }
    }

    #[test]
    fn uvarint128_roundtrip() {
        let cases = [0u128, 1, 127, 128, u128::MAX, (1u128 << 100) + 7];
        for &v in &cases {
            let mut buf = Vec::new();
            write_uvarint128(&mut buf, v);
            let mut pos = 0;
            assert_eq!(read_uvarint128(&buf, &mut pos).unwrap(), v);
        }
    }

    #[test]
    fn zigzag_roundtrip() {
        let cases = [0i64, -1, 1, -2, 2, i64::MIN, i64::MAX];
        for &v in &cases {
            assert_eq!(unzigzag_i64(zigzag_i64(v)), v);
        }
        let cases128 = [0i128, -1, 1, i128::MIN, i128::MAX];
        for &v in &cases128 {
            assert_eq!(unzigzag_i128(zigzag_i128(v)), v);
        }
    }
}
