//! Physical key spaces and MVCC version-chain keys (`storage-engine.md` §5.2/§5.3).
//!
//! Every key begins with a 1-byte keyspace prefix so records, index entries,
//! overflow fragments, and catalog metadata share one ordered namespace.
//!
//! ## Deviation from the written spec (evidence-driven)
//!
//! `storage-engine.md` §5.3 proposes `desc(varint(commit_ts))` — the bitwise
//! inversion of a **LEB128** `commit_ts` — to order versions newest-first.
//! LEB128 varints are **not** lexicographically order-preserving (e.g. `16384`
//! encodes as `80 80 01` and `16383` as `FF 7F`, so the byte order is `16384 <
//! 16383`), so inverting the varint bytes does **not** yield descending numeric
//! order. This prototype therefore uses a **fixed-width 8-byte big-endian**
//! `commit_ts` with the bytes inverted, which is order-preserving. This is
//! recorded as ADR-009, which also corrects `storage-engine.md` §5.2–§5.3.

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::RecordId;

/// Keyspace prefix: MVCC record versions.
pub const KS_RECORD: u8 = 0x01;
/// Keyspace prefix: index entries.
pub const KS_INDEX: u8 = 0x02;
/// Keyspace prefix: overflow fragments.
pub const KS_OVERFLOW: u8 = 0x03;
/// Keyspace prefix: catalog metadata.
pub const KS_CATALOG: u8 = 0x04;
/// Keyspace prefix: projection materialized records (M4).
///
/// Projection persistence is kept in its **own** prefix range, separate from the
/// authoritative source keyspaces (`KS_RECORD`/`KS_INDEX`): the projection engine
/// exclusively owns `0x05..=0x09` and never writes a source key, and the source
/// transaction manager never writes a projection key.
pub const KS_PROJ_RECORD: u8 = 0x05;
/// Keyspace prefix: projection indexes (independent of source indexes).
pub const KS_PROJ_INDEX: u8 = 0x06;
/// Keyspace prefix: projection catalog (definitions, versions, lifecycle).
pub const KS_PROJ_CATALOG: u8 = 0x07;
/// Keyspace prefix: projection runtime state (aggregate accumulators, change
/// cursors, lag metadata).
pub const KS_PROJ_STATE: u8 = 0x08;
/// Keyspace prefix: the durable committed-change feed, written atomically with a
/// source commit so a change can never be silently lost.
pub const KS_PROJ_CHANGE: u8 = 0x09;

/// The first projection keyspace prefix; every projection key is `>=` this value.
pub const KS_PROJECTION_START: u8 = KS_PROJ_RECORD;

/// The shared `(keyspace, table_id, record_id)` prefix of a record's version chain.
pub fn record_prefix(table_id: u64, id: &RecordId) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + 5 + 16);
    key.push(KS_RECORD);
    write_uvarint(&mut key, table_id);
    key.extend_from_slice(id.as_bytes());
    key
}

/// The full version-chain key for one `(table_id, record_id, commit_ts)`.
///
/// `commit_ts` is stored as inverted big-endian bytes so a forward prefix scan
/// visits the **newest** version first (see the module note on the spec deviation).
pub fn record_version_key(table_id: u64, id: &RecordId, commit_ts: u64) -> Vec<u8> {
    let mut key = record_prefix(table_id, id);
    for b in commit_ts.to_be_bytes() {
        key.push(!b);
    }
    key
}

/// Decode a record version key back into `(table_id, record_id, commit_ts)`.
///
/// The exact inverse of [`record_version_key`]. Returns `None` when `key` is not a
/// well-formed record version key — wrong keyspace byte, a truncated key, or
/// trailing bytes after the fixed-width timestamp — so a caller can use it to
/// reject foreign key shapes without panicking.
pub fn parse_record_version_key(key: &[u8]) -> Option<(u64, RecordId, u64)> {
    if key.first() != Some(&KS_RECORD) {
        return None;
    }
    let mut pos = 1usize;
    let table_id = read_uvarint(key, &mut pos).ok()?;
    // 16-byte record id followed by the fixed 8-byte inverted big-endian commit_ts.
    if key.len() != pos + 16 + 8 {
        return None;
    }
    let mut id_bytes = [0u8; 16];
    id_bytes.copy_from_slice(&key[pos..pos + 16]);
    pos += 16;
    let mut be = [0u8; 8];
    for (i, b) in key[pos..pos + 8].iter().enumerate() {
        be[i] = !*b;
    }
    Some((
        table_id,
        RecordId::from_bytes(id_bytes),
        u64::from_be_bytes(be),
    ))
}

/// The exclusive upper bound for a prefix scan: increments the last non-`0xff` byte.
///
/// Returns `None` when the prefix is all `0xff` (i.e. scans to the end).
pub fn prefix_upper_bound(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut bound = prefix.to_vec();
    while let Some(last) = bound.last_mut() {
        if *last == 0xff {
            bound.pop();
        } else {
            *last += 1;
            return Some(bound);
        }
    }
    None
}

/// The catalog key for a named entity: `0x04 || varint(entity) || name`.
pub fn catalog_key(entity: u64, name: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + 5 + name.len());
    key.push(KS_CATALOG);
    write_uvarint(&mut key, entity);
    key.extend_from_slice(name.as_bytes());
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Invert the trailing 8-byte big-endian commit timestamp of a version key.
    fn decode_version_ts(key: &[u8]) -> u64 {
        let raw = &key[key.len() - 8..];
        let mut be = [0u8; 8];
        for (i, b) in raw.iter().enumerate() {
            be[i] = !*b;
        }
        u64::from_be_bytes(be)
    }

    #[test]
    fn version_keys_sort_newest_first() {
        let id = RecordId::new_v7();
        let mut keys = [
            record_version_key(1, &id, 100),
            record_version_key(1, &id, 300),
            record_version_key(1, &id, 200),
        ];
        keys.sort();
        // Newest (300) must sort first under an ascending scan.
        assert!(keys[0] < keys[1] && keys[1] < keys[2]);
        // And the raw encodings must be descending by numeric commit_ts.
        let decoded: Vec<u64> = keys.iter().map(|k| decode_version_ts(k)).collect();
        assert_eq!(decoded, vec![300, 200, 100]);
    }

    #[test]
    fn parse_version_key_roundtrips_and_rejects_foreign_keys() {
        let id = RecordId::from_bytes([0x9a; 16]);
        let key = record_version_key(7, &id, 123_456);
        assert_eq!(parse_record_version_key(&key), Some((7, id, 123_456)));
        // Wrong keyspace / truncated / trailing bytes are rejected, never panicking.
        assert_eq!(parse_record_version_key(&[0x02, 0x01]), None);
        assert_eq!(parse_record_version_key(&key[..key.len() - 1]), None);
        let mut extended = key.clone();
        extended.push(0x00);
        assert_eq!(parse_record_version_key(&extended), None);
    }

    #[test]
    fn prefix_upper_bound_handles_trailing_ff() {
        assert_eq!(prefix_upper_bound(&[0x01, 0x02]), Some(vec![0x01, 0x03]));
        assert_eq!(prefix_upper_bound(&[0x01, 0xff]), Some(vec![0x02]));
        assert_eq!(prefix_upper_bound(&[0xff, 0xff]), None);
    }

    /// Fixed-width big-endian inverted `commit_ts` is exactly order-reversing and
    /// lossless for every 64-bit timestamp, at every byte-width boundary.
    #[test]
    fn version_key_commit_ts_boundaries_are_exact() {
        let id = RecordId::new_v7();
        // 0 and u64::MAX are the extreme ends; the byte width is fixed at 8, so
        // these are the values most likely to expose a variable-width bug.
        let ts = [
            0u64,
            1,
            0xff,
            0x100,
            0xffff,
            0x1_0000,
            i64::MAX as u64,
            u64::MAX - 1,
            u64::MAX,
        ];
        for &t in &ts {
            let key = record_version_key(1, &id, t);
            // Key length is invariant (prefix + 8 fixed bytes), so no timestamp
            // length can leak into the ordering.
            assert_eq!(key.len(), id.as_bytes().len() + 1 + 8 + 1);
            assert_eq!(decode_version_ts(&key), t, "round-trip for {t}");
        }
        // u64::MAX ("newest") sorts before 0 under an ascending scan.
        assert!(record_version_key(1, &id, u64::MAX) < record_version_key(1, &id, 0));
    }

    proptest! {
        /// For any two timestamps on the same record, the encoded version keys sort
        /// in the *inverse* order of the timestamps, and each decodes back exactly.
        #[test]
        fn version_keys_order_is_inverse_of_commit_ts(a: u64, b: u64) {
            let id = RecordId::from_bytes([0x11; 16]);
            let ka = record_version_key(7, &id, a);
            let kb = record_version_key(7, &id, b);
            prop_assert_eq!(a.cmp(&b), kb.cmp(&ka));
            prop_assert_eq!(decode_version_ts(&ka), a);
            prop_assert_eq!(decode_version_ts(&kb), b);
        }
    }
}
