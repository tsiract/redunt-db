//! The logical record and its format-v1 physical encoding (ADR-003).
//!
//! Layout is defined by `docs/plans/architecture/record-format.md` §4: a fixed
//! header, a sorted typed field array, and a trailing CRC32. The typed `id`
//! column is **not** duplicated in the field array — the header `record_id` *is*
//! that field.
//!
//! ## Prototype scope (Phase 0, Experiment 1)
//!
//! - Inline encoding only. Out-of-line/large-value **overflow** (`record-format.md`
//!   §8) is *not* implemented here; [`Error::RecordTooLarge`] is returned instead of
//!   silently truncating. See `.checkpoint.md` for the deferral note.
//! - `commit_timestamp` is carried in the header as a varint (forward-compatible,
//!   small for the common case). The MVCC **ordering** key uses a fixed-width
//!   big-endian form — see `redunt-storage` — because LEB128 varints are not
//!   lexicographically order-preserving.

use crate::codec::{
    read_bytes, read_uvarint, read_uvarint128, unzigzag_i128, unzigzag_i64, write_uvarint,
    write_uvarint128, zigzag_i128, zigzag_i64,
};
use crate::error::{Error, Result};
use crate::id::RecordId;
use crate::schema::{ColumnId, ID_COLUMN};
use crate::value::Value;

/// Physical format discriminator for this decoder (`record-format.md` §4.1).
pub const FORMAT_VERSION: u8 = 1;

/// Header flag: the record has out-of-line overflow fragments (§8). Reserved in
/// this prototype (overflow is not implemented); the bit is preserved on round-trip.
pub const FLAG_HAS_OVERFLOW: u32 = 0x01;
/// Header flag: the record is a tombstone (a logical delete).
pub const FLAG_TOMBSTONE: u32 = 0x02;
/// Header flag: the record carries record-level metadata.
pub const FLAG_HAS_METADATA: u32 = 0x04;

/// A logical record: identity + version metadata + typed fields.
///
/// `fields` is kept sorted by [`ColumnId`] and never contains [`ID_COLUMN`] (the
/// header id carries it). Use [`Record::new`] to construct one safely.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// Permanent global identity (UUIDv7).
    pub id: RecordId,
    /// Logical table/projection this record belongs to.
    pub table_id: u64,
    /// Schema version the record was written under.
    pub schema_version: u32,
    /// MVCC lineage counter for this record (starts at 1).
    pub record_version: u64,
    /// `CommitTs` (µs) that orders versions and defines snapshots.
    pub commit_timestamp: u64,
    /// Header bitfield ([`FLAG_HAS_OVERFLOW`] / [`FLAG_TOMBSTONE`] / [`FLAG_HAS_METADATA`]).
    pub flags: u32,
    /// Typed fields, sorted ascending by column id.
    pub fields: Vec<(ColumnId, Value)>,
}

impl Record {
    /// Build a record from fields, sorting them by column id and rejecting the
    /// implicit `id` column (`column_id = 1`) and duplicate column ids.
    pub fn new(
        id: RecordId,
        table_id: u64,
        schema_version: u32,
        fields: Vec<(ColumnId, Value)>,
    ) -> Result<Self> {
        let mut record = Record {
            id,
            table_id,
            schema_version,
            record_version: 1,
            commit_timestamp: 0,
            flags: 0,
            fields,
        };
        record.normalize_fields()?;
        Ok(record)
    }

    /// Sort `fields` and validate the column-id invariants.
    fn normalize_fields(&mut self) -> Result<()> {
        self.fields.sort_by_key(|(id, _)| *id);
        let mut prev: Option<ColumnId> = None;
        for (id, _) in &self.fields {
            if *id == ID_COLUMN {
                return Err(Error::Schema(
                    "the implicit id column (column_id 1) must not appear in the field array"
                        .into(),
                ));
            }
            if Some(*id) == prev {
                return Err(Error::Schema(format!(
                    "duplicate column id {} in record field array",
                    id.0
                )));
            }
            prev = Some(*id);
        }
        Ok(())
    }

    /// Whether this record is a tombstone (logical delete).
    pub fn is_tombstone(&self) -> bool {
        self.flags & FLAG_TOMBSTONE != 0
    }

    /// Look up a field value by column id.
    pub fn field(&self, id: ColumnId) -> Option<&Value> {
        self.fields
            .iter()
            .find_map(|(cid, v)| (*cid == id).then_some(v))
    }

    /// Encode to format v1 bytes (header + field array + CRC32 trailer).
    ///
    /// Returns [`Error::RecordTooLarge`] if the encoded body exceeds `max_bytes`;
    /// this prototype does not spill to the overflow region (`record-format.md` §8).
    pub fn encode(&self, max_bytes: usize) -> Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(64 + self.fields.len() * 12);
        buf.push(FORMAT_VERSION);
        buf.extend_from_slice(self.id.as_bytes());
        write_uvarint(&mut buf, self.table_id);
        write_uvarint(&mut buf, u64::from(self.schema_version));
        write_uvarint(&mut buf, self.record_version);
        write_uvarint(&mut buf, self.commit_timestamp);
        write_uvarint(&mut buf, u64::from(self.flags));
        write_uvarint(&mut buf, self.fields.len() as u64);
        for (column_id, value) in &self.fields {
            write_uvarint(&mut buf, u64::from(column_id.0));
            encode_value(&mut buf, value)?;
        }
        if buf.len() > max_bytes {
            return Err(Error::RecordTooLarge {
                size: buf.len(),
                limit: max_bytes,
            });
        }
        let crc = crc32fast::hash(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        Ok(buf)
    }

    /// Decode format-v1 bytes produced by [`Record::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        // Verify the trailing CRC32 first (cheap corruption / torn-write check).
        if bytes.len() < 4 {
            return Err(Error::Truncated {
                offset: 0,
                needed: 4,
                available: bytes.len(),
            });
        }
        let (body, trailer) = bytes.split_at(bytes.len() - 4);
        let stored = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let computed = crc32fast::hash(body);
        if stored != computed {
            return Err(Error::CrcMismatch { stored, computed });
        }

        let mut pos = 0usize;
        let format_version = body[pos];
        if format_version != FORMAT_VERSION {
            return Err(Error::UnknownFormatVersion(format_version));
        }
        pos += 1;
        let mut id_bytes = [0u8; 16];
        id_bytes.copy_from_slice(read_bytes(body, &mut pos, 16)?);
        let id = RecordId::from_bytes(id_bytes);
        let table_id = read_uvarint(body, &mut pos)?;
        let schema_version = read_uvarint(body, &mut pos)? as u32;
        let record_version = read_uvarint(body, &mut pos)?;
        let commit_timestamp = read_uvarint(body, &mut pos)?;
        let flags = read_uvarint(body, &mut pos)? as u32;
        let field_count = read_uvarint(body, &mut pos)?;
        let mut fields = Vec::with_capacity(field_count.min(1024) as usize);
        for _ in 0..field_count {
            let column_id = ColumnId(read_uvarint(body, &mut pos)? as u32);
            let value = decode_value(body, &mut pos)?;
            fields.push((column_id, value));
        }
        if pos != body.len() {
            return Err(Error::Schema(format!(
                "trailing {} bytes after field array",
                body.len() - pos
            )));
        }
        let mut record = Record {
            id,
            table_id,
            schema_version,
            record_version,
            commit_timestamp,
            flags,
            fields,
        };
        record.normalize_fields()?;
        Ok(record)
    }
}

/// Encode one typed field value: `type_tag (u8)` then the type-specific payload.
fn encode_value(buf: &mut Vec<u8>, value: &Value) -> Result<()> {
    buf.push(value.type_tag());
    match value {
        Value::Null => {
            // Null is variable-length with a zero length (`record-format.md` §4.2).
            write_uvarint(buf, 0);
        }
        Value::Bool(b) => buf.push(u8::from(*b)),
        Value::Int(i) => write_uvarint(buf, zigzag_i64(*i)),
        Value::Float(f) => buf.extend_from_slice(&f.to_le_bytes()),
        Value::Decimal { scale, unscaled } => {
            write_uvarint(buf, u64::from(*scale));
            write_uvarint128(buf, zigzag_i128(*unscaled));
        }
        Value::String(s) => {
            write_uvarint(buf, s.len() as u64);
            buf.extend_from_slice(s.as_bytes());
        }
        Value::Bytes(b) => {
            write_uvarint(buf, b.len() as u64);
            buf.extend_from_slice(b);
        }
        Value::Uuid(u) => buf.extend_from_slice(u.as_bytes()),
        Value::Timestamp(micros) => write_uvarint(buf, zigzag_i64(*micros)),
        Value::Json(j) => {
            let text = serde_json::to_vec(j)?;
            write_uvarint(buf, text.len() as u64);
            buf.extend_from_slice(&text);
        }
    }
    Ok(())
}

/// Decode one typed field value; `pos` points at the type tag.
fn decode_value(body: &[u8], pos: &mut usize) -> Result<Value> {
    let type_tag = read_bytes(body, pos, 1)?[0];
    match type_tag {
        0x00 => {
            let len = read_uvarint(body, pos)?;
            if len != 0 {
                return Err(Error::Schema(format!("Null field declared length {len}")));
            }
            Ok(Value::Null)
        }
        0x01 => {
            let b = read_bytes(body, pos, 1)?[0];
            Ok(Value::Bool(b != 0))
        }
        0x02 => Ok(Value::Int(unzigzag_i64(read_uvarint(body, pos)?))),
        0x03 => {
            let raw = read_bytes(body, pos, 8)?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(raw);
            Ok(Value::Float(f64::from_le_bytes(arr)))
        }
        0x04 => {
            let scale = read_uvarint(body, pos)? as u32;
            let unscaled = unzigzag_i128(read_uvarint128(body, pos)?);
            Ok(Value::Decimal { scale, unscaled })
        }
        0x05 => {
            let len = read_uvarint(body, pos)? as usize;
            let raw = read_bytes(body, pos, len)?;
            Ok(Value::String(String::from_utf8(raw.to_vec())?))
        }
        0x06 => {
            let len = read_uvarint(body, pos)? as usize;
            Ok(Value::Bytes(read_bytes(body, pos, len)?.to_vec()))
        }
        0x07 => {
            let raw = read_bytes(body, pos, 16)?;
            let mut arr = [0u8; 16];
            arr.copy_from_slice(raw);
            Ok(Value::Uuid(uuid::Uuid::from_bytes(arr)))
        }
        0x08 => Ok(Value::Timestamp(unzigzag_i64(read_uvarint(body, pos)?))),
        0x09 => {
            let len = read_uvarint(body, pos)? as usize;
            let raw = read_bytes(body, pos, len)?;
            Ok(Value::Json(serde_json::from_slice(raw)?))
        }
        other => Err(Error::UnknownTypeTag(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ColumnId;

    fn sample_record() -> Record {
        let id = RecordId::from_bytes([
            0x01, 0x91, 0xb2, 0xc3, 0xd4, 0xe5, 0x7f, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ]);
        Record::new(
            id,
            1,
            1,
            vec![
                (ColumnId(2), Value::String("Ada".into())),
                (ColumnId(3), Value::String("ada@example.com".into())),
                (
                    ColumnId(4),
                    Value::Json(serde_json::json!({"region": "APAC"})),
                ),
            ],
        )
        .unwrap()
    }

    #[test]
    fn roundtrip_preserves_all_field_types() {
        let id = RecordId::new_v7();
        let record = Record::new(
            id,
            7,
            3,
            vec![
                (ColumnId(2), Value::Bool(true)),
                (ColumnId(3), Value::Int(-42)),
                (ColumnId(4), Value::Float(3.5)),
                (
                    ColumnId(5),
                    Value::Decimal {
                        scale: 2,
                        unscaled: -12345,
                    },
                ),
                (ColumnId(6), Value::String("hello".into())),
                (ColumnId(7), Value::Bytes(vec![0, 1, 2, 255])),
                (ColumnId(8), Value::Uuid(uuid::Uuid::now_v7())),
                (ColumnId(9), Value::Timestamp(1_767_000_000_000_000)),
                (ColumnId(10), Value::Null),
                (
                    ColumnId(11),
                    Value::Json(serde_json::json!({"a": [1, 2, 3], "b": "x"})),
                ),
            ],
        )
        .unwrap();
        let bytes = record.encode(1024 * 1024).unwrap();
        let decoded = Record::decode(&bytes).unwrap();
        assert_eq!(record, decoded);
    }

    #[test]
    fn worked_example_is_78_bytes() {
        // Matches `record-format.md` §9.2 exactly (field mix + ids + versions).
        let mut record = sample_record();
        record.record_version = 1;
        record.commit_timestamp = 1_767_000_000_000_000;
        let bytes = record.encode(1024).unwrap();
        assert_eq!(bytes.len(), 78, "worked example must be 78 bytes");
        assert_eq!(bytes[0], 1, "format_version");
        assert_eq!(&bytes[17..18], &[1], "table_id = 1");
    }

    #[test]
    fn crc_mismatch_is_detected() {
        let mut bytes = sample_record().encode(1024).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        assert!(matches!(
            Record::decode(&bytes),
            Err(Error::CrcMismatch { .. })
        ));
    }

    #[test]
    fn rejects_id_column_in_field_array() {
        let id = RecordId::new_v7();
        let err = Record::new(id, 1, 1, vec![(ID_COLUMN, Value::Int(1))]);
        assert!(err.is_err());
    }

    #[test]
    fn rejects_oversized_record_instead_of_truncating() {
        let id = RecordId::new_v7();
        let big = "x".repeat(4096);
        let record = Record::new(id, 1, 1, vec![(ColumnId(2), Value::String(big))]).unwrap();
        assert!(matches!(
            record.encode(1024),
            Err(Error::RecordTooLarge { .. })
        ));
    }

    #[test]
    fn fields_are_sorted_on_construction() {
        let id = RecordId::new_v7();
        let record = Record::new(
            id,
            1,
            1,
            vec![
                (ColumnId(9), Value::Int(9)),
                (ColumnId(2), Value::Int(2)),
                (ColumnId(5), Value::Int(5)),
            ],
        )
        .unwrap();
        let ids: Vec<u32> = record.fields.iter().map(|(c, _)| c.0).collect();
        assert_eq!(ids, vec![2, 5, 9]);
    }
}

/// REC-1 (competitive-research re-validation): property tests that the format-v1
/// codec never returns a **wrong field** and never silently accepts a corrupted
/// record. ADR-003 pins a fixed header + CRC32; these properties are the
/// regression guard that a future field/format change cannot mutate a decoded
/// field set or bypass the checksum.
#[cfg(test)]
mod prop_tests {
    use super::*;
    use crate::schema::ColumnId;
    use proptest::prelude::*;

    /// Finite, non-NaN floats only: `f64` equality is reflexively broken by NaN,
    /// which would make a value-equality property meaningless rather than test it.
    fn arb_value() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::Int),
            prop::num::f64::NORMAL.prop_map(Value::Float),
            (0u32..=9, any::<i128>())
                .prop_map(|(scale, unscaled)| Value::Decimal { scale, unscaled }),
            "[a-zA-Z0-9 ]{0,12}".prop_map(Value::String),
            prop::collection::vec(any::<u8>(), 0..16).prop_map(Value::Bytes),
            any::<[u8; 16]>().prop_map(|b| Value::Uuid(uuid::Uuid::from_bytes(b))),
            any::<i64>().prop_map(Value::Timestamp),
            "[a-z]{0,8}".prop_map(|s| Value::Json(serde_json::json!({ "k": s }))),
        ]
    }

    fn arb_record() -> impl Strategy<Value = Record> {
        (
            any::<[u8; 16]>(),
            0u64..4096,
            0u32..64,
            any::<u64>(),
            any::<u64>(),
            any::<u32>(),
            prop::collection::vec((2u32..2048, arb_value()), 0..8),
        )
            .prop_map(
                |(id, table_id, schema, rec_ver, commit_ts, flags, fields)| {
                    let mut fields: Vec<(ColumnId, Value)> =
                        fields.into_iter().map(|(c, v)| (ColumnId(c), v)).collect();
                    // `Record::new` rejects duplicate column ids, so de-duplicate first.
                    fields.sort_by_key(|(c, _)| *c);
                    fields.dedup_by_key(|(c, _)| *c);
                    let mut record =
                        Record::new(RecordId::from_bytes(id), table_id, schema, fields).unwrap();
                    record.record_version = rec_ver;
                    record.commit_timestamp = commit_ts;
                    record.flags = flags;
                    record
                },
            )
    }

    proptest! {
        /// A record round-trips field-for-field: same id, header, and every typed
        /// value — the codec never returns a different field for one it embedded.
        #[test]
        fn record_roundtrips_without_field_drift(record in arb_record()) {
            let bytes = record.encode(1 << 20).unwrap();
            let decoded = Record::decode(&bytes).unwrap();
            prop_assert_eq!(&record, &decoded);
        }

        /// CRC32 covers the whole body: flipping any single body byte is always
        /// rejected, never decoded into a silently different record.
        #[test]
        fn any_body_corruption_is_rejected(record in arb_record(), byte in any::<prop::sample::Index>()) {
            let bytes = record.encode(1 << 20).unwrap();
            let body_len = bytes.len() - 4;
            prop_assume!(body_len > 0);
            let at = byte.index(body_len);
            let mut corrupted = bytes.clone();
            corrupted[at] ^= 0xff;
            prop_assert!(Record::decode(&corrupted).is_err());
        }

        /// A truncated frame is rejected rather than partially decoded.
        #[test]
        fn truncation_is_rejected(record in arb_record()) {
            let bytes = record.encode(1 << 20).unwrap();
            prop_assume!(bytes.len() > 5);
            prop_assert!(Record::decode(&bytes[..bytes.len() - 1]).is_err());
        }
    }
}
