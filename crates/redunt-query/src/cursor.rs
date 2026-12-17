//! Opaque keyset-pagination cursors.
//!
//! A cursor is the durable, self-contained position of a paginated scan: it pins
//! the **snapshot** (`CommitTs`) so successive pages are mutually consistent
//! (`query-execution.md` §3.1) and carries the **last sort key** plus the last
//! row's id as a tie-breaker. Resuming a page adds a strict "greater than" bound
//! rather than an `OFFSET`, so page latency does not grow with the page index.
//!
//! The token is **opaque bytes**; callers must treat it as a blob. Components are
//! encoded with the canonical order-preserving index codec
//! (`redunt_index::encode_value`), so a cursor is a valid position under the same
//! total order the executor and indexes use.

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::{RecordId, Value};
use redunt_index::{decode_components, encode_value};

use crate::error::{Error, Result};

const ID_LEN: usize = 16;

/// A resumable position in a paginated, possibly snapshot-pinned scan.
#[derive(Clone, Debug, PartialEq)]
pub struct KeysetCursor {
    /// The pinned snapshot timestamp (the `CommitTs` the pages are consistent as of).
    pub snapshot_ts: u64,
    /// The sort-key values of the last row returned, in sort order.
    pub last: Vec<Value>,
    /// The record id of the last row returned (the stable tie-breaker).
    pub last_id: RecordId,
}

impl KeysetCursor {
    /// Build a cursor from a row that was just returned.
    pub fn from_row(snapshot_ts: u64, sort_values: Vec<Value>, last_id: RecordId) -> Self {
        KeysetCursor {
            snapshot_ts,
            last: sort_values,
            last_id,
        }
    }

    /// Encode to opaque bytes (order-preserving component encoding + snapshot + id).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(8 + 16 + self.last.len() * 12 + 1);
        out.extend_from_slice(&self.snapshot_ts.to_be_bytes());
        write_uvarint(&mut out, self.last.len() as u64);
        for v in &self.last {
            let bytes = encode_value(v).map_err(|e| {
                Error::InvalidCursor(format!("sort key value is not encodable: {e}"))
            })?;
            write_uvarint(&mut out, bytes.len() as u64);
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(self.last_id.as_bytes());
        Ok(out)
    }

    /// Decode a token produced by [`KeysetCursor::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut pos = 0usize;
        if bytes.len() < 8 + ID_LEN {
            return Err(Error::InvalidCursor("cursor token too short".into()));
        }
        let mut ts = [0u8; 8];
        ts.copy_from_slice(&bytes[pos..pos + 8]);
        pos += 8;
        let snapshot_ts = u64::from_be_bytes(ts);
        let count = read_uvarint(bytes, &mut pos)
            .map_err(|e| Error::InvalidCursor(format!("bad component count: {e}")))?;
        let mut last = Vec::with_capacity(count.min(64) as usize);
        for _ in 0..count {
            let len = read_uvarint(bytes, &mut pos)
                .map_err(|e| Error::InvalidCursor(format!("bad component length: {e}")))?;
            let end = pos + len as usize;
            if end > bytes.len() {
                return Err(Error::InvalidCursor("component runs past token".into()));
            }
            let comps = decode_components(&bytes[pos..end])
                .map_err(|e| Error::InvalidCursor(format!("bad component: {e}")))?;
            if comps.len() != 1 {
                return Err(Error::InvalidCursor(
                    "cursor component must encode exactly one value".into(),
                ));
            }
            last.push(comps.into_iter().next().unwrap().0);
            pos = end;
        }
        let end = pos + ID_LEN;
        if end != bytes.len() {
            return Err(Error::InvalidCursor(
                "cursor token has a malformed id trailer".into(),
            ));
        }
        let mut id = [0u8; ID_LEN];
        id.copy_from_slice(&bytes[pos..end]);
        Ok(KeysetCursor {
            snapshot_ts,
            last,
            last_id: RecordId::from_bytes(id),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_roundtrips() {
        let c = KeysetCursor::from_row(
            42,
            vec![Value::Uuid(uuid::Uuid::from_bytes([7; 16])), Value::Int(-3)],
            RecordId::from_bytes([9; 16]),
        );
        let bytes = c.encode().unwrap();
        assert_eq!(KeysetCursor::decode(&bytes).unwrap(), c);
    }

    #[test]
    fn truncated_cursor_is_rejected() {
        let c = KeysetCursor::from_row(1, vec![Value::Int(1)], RecordId::from_bytes([1; 16]));
        let bytes = c.encode().unwrap();
        assert!(KeysetCursor::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(KeysetCursor::decode(&[0u8; 4]).is_err());
    }
}
