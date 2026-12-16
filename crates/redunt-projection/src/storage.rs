//! Physical key layout for projection persistence.
//!
//! Every projection key is prefixed by a `KS_PROJ_*` keyspace byte
//! ([`redunt_storage::keyspace`]), strictly separate from the authoritative source
//! keyspaces `KS_RECORD`/`KS_INDEX`. The sub-layout below is private to this crate.

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_core::RecordId;
use redunt_storage::keyspace::{
    KS_PROJ_CATALOG, KS_PROJ_CHANGE, KS_PROJ_INDEX, KS_PROJ_RECORD, KS_PROJ_STATE,
};

/// Sub-key discriminator within the projection catalog keyspace.
const CAT_DEF: u8 = 0x01;
const CAT_NAME: u8 = 0x02;
const CAT_CURRENT: u8 = 0x03;
const CAT_LIST: u8 = 0x04;
const CAT_COUNTER: u8 = 0x05;

/// Sub-key discriminator within the projection runtime-state keyspace.
const ST_LIFECYCLE: u8 = 0x01;
const ST_WATERMARK: u8 = 0x02;
const ST_GEN: u8 = 0x03;
const ST_REL: u8 = 0x04;
const ST_AGG: u8 = 0x05;
const ST_LAG: u8 = 0x06;
const ST_BUILD: u8 = 0x07;

/// The catalog sub-key tag for a definition record (`0x01`).
pub const CATALOG_DEF_TAG: u8 = CAT_DEF;

// --- catalog -----------------------------------------------------------------

/// `[CATALOG, CAT_DEF, varint(id), be32(version)]` — one immutable definition version.
pub fn catalog_def_key(id: u32, version: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_CATALOG, CAT_DEF];
    write_uvarint(&mut k, u64::from(id));
    k.extend_from_slice(&version.to_be_bytes());
    k
}

/// The prefix shared by every version of one projection's definition.
pub fn catalog_def_prefix(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_CATALOG, CAT_DEF];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[CATALOG, CAT_NAME, name]` — the unique name → id mapping.
pub fn catalog_name_key(name: &str) -> Vec<u8> {
    let mut k = vec![KS_PROJ_CATALOG, CAT_NAME];
    k.extend_from_slice(name.as_bytes());
    k
}

/// `[CATALOG, CAT_CURRENT, varint(id)]` — the current definition version (be32).
pub fn catalog_current_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_CATALOG, CAT_CURRENT];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[CATALOG, CAT_LIST, varint(id)]` — presence key for enumerating projections.
pub fn catalog_list_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_CATALOG, CAT_LIST];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// The prefix of the id list (for a bounded enumeration).
pub fn catalog_list_prefix() -> Vec<u8> {
    vec![KS_PROJ_CATALOG, CAT_LIST]
}

/// `[CATALOG, CAT_COUNTER]` — the monotonic projection-id allocator (be32).
pub fn catalog_counter_key() -> Vec<u8> {
    vec![KS_PROJ_CATALOG, CAT_COUNTER]
}

// --- runtime state -----------------------------------------------------------

/// `[STATE, LIFECYCLE, varint(id)]` — the mutable lifecycle record.
pub fn state_lifecycle_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_LIFECYCLE];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[STATE, WATERMARK, varint(id)]` — the last applied source commit (be64).
pub fn state_watermark_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_WATERMARK];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[STATE, GEN, varint(id)]` — current and (optional) building generation (be32 + be32).
pub fn state_gen_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_GEN];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// The prefix of one relation's maintenance index (`fk value -> child id`).
pub fn state_rel_prefix(id: u32, rel: usize) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_REL];
    write_uvarint(&mut k, u64::from(id));
    write_uvarint(&mut k, rel as u64);
    k
}

/// The prefix of one projection's aggregate accumulator state.
pub fn state_agg_prefix(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_AGG];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[STATE, LAG, varint(id)]` — the exposed lag metadata record.
pub fn state_lag_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_LAG];
    write_uvarint(&mut k, u64::from(id));
    k
}

/// `[STATE, BUILD, varint(id)]` — the in-progress build record.
///
/// Holds `(building_gen: u32, snapshot_ts: u64, cursor: 16-byte anchor id)` so an
/// interrupted backfill can resume at the exact same source snapshot with a
/// durable, bounded cursor. Removed atomically on publication.
pub fn state_build_key(id: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_STATE, ST_BUILD];
    write_uvarint(&mut k, u64::from(id));
    k
}

// --- projection records and indexes ------------------------------------------

/// The prefix of one projection generation's materialized records.
pub fn proj_record_prefix(id: u32, gen: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_RECORD];
    write_uvarint(&mut k, u64::from(id));
    write_uvarint(&mut k, u64::from(gen));
    k
}

/// The full key of one materialized projection record.
pub fn proj_record_key(id: u32, gen: u32, rec: &RecordId) -> Vec<u8> {
    let mut k = proj_record_prefix(id, gen);
    k.extend_from_slice(rec.as_bytes());
    k
}

/// The prefix of one projection index in one generation.
pub fn proj_index_prefix(id: u32, gen: u32, index_local: u32) -> Vec<u8> {
    let mut k = vec![KS_PROJ_INDEX];
    write_uvarint(&mut k, u64::from(id));
    write_uvarint(&mut k, u64::from(gen));
    write_uvarint(&mut k, u64::from(index_local));
    k
}

// --- committed-change feed ---------------------------------------------------

/// `[CHANGE, be64(commit_ts), varint(table_id), id(16)]` — an ordered change entry.
///
/// `commit_ts` is plain big-endian so a forward scan yields changes in commit order.
pub fn change_key(commit_ts: u64, table_id: u64, rec: &RecordId) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + 8 + 5 + 16);
    k.push(KS_PROJ_CHANGE);
    k.extend_from_slice(&commit_ts.to_be_bytes());
    write_uvarint(&mut k, table_id);
    k.extend_from_slice(rec.as_bytes());
    k
}

/// The scan start for "every change with `commit_ts >= from`".
pub fn change_scan_start(from: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + 8);
    k.push(KS_PROJ_CHANGE);
    k.extend_from_slice(&from.to_be_bytes());
    k
}

/// The prefix covering the whole change feed.
pub fn change_prefix() -> Vec<u8> {
    vec![KS_PROJ_CHANGE]
}

/// Decode a change-feed key back into `(commit_ts, table_id, record_id)`.
pub fn parse_change_key(key: &[u8]) -> Option<(u64, u64, RecordId)> {
    if key.first() != Some(&KS_PROJ_CHANGE) || key.len() < 1 + 8 + 1 + 16 {
        return None;
    }
    let mut ts_bytes = [0u8; 8];
    ts_bytes.copy_from_slice(&key[1..9]);
    let commit_ts = u64::from_be_bytes(ts_bytes);
    let mut pos = 9usize;
    let table_id = read_uvarint(key, &mut pos).ok()?;
    if key.len() != pos + 16 {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&key[pos..pos + 16]);
    Some((commit_ts, table_id, RecordId::from_bytes(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_key_roundtrips_and_orders_by_commit() {
        let a = RecordId::from_bytes([0xaa; 16]);
        let b = RecordId::from_bytes([0xbb; 16]);
        let k1 = change_key(10, 1, &a);
        let k2 = change_key(20, 1, &b);
        assert!(k1 < k2, "smaller commit_ts sorts first");
        assert_eq!(parse_change_key(&k1), Some((10, 1, a)));
        assert_eq!(parse_change_key(&k2), Some((20, 1, b)));
        // Foreign / malformed keys are rejected without panicking.
        assert_eq!(parse_change_key(&[0x08, 0x01]), None);
        assert_eq!(parse_change_key(&k1[..k1.len() - 1]), None);
    }

    #[test]
    fn keyspaces_are_distinct() {
        assert_eq!(catalog_def_key(1, 1)[0], KS_PROJ_CATALOG);
        assert_eq!(
            proj_record_key(1, 0, &RecordId::from_bytes([0; 16]))[0],
            KS_PROJ_RECORD
        );
        assert_eq!(proj_index_prefix(1, 0, 0)[0], KS_PROJ_INDEX);
        assert_eq!(state_watermark_key(1)[0], KS_PROJ_STATE);
        assert_eq!(
            change_key(1, 1, &RecordId::from_bytes([0; 16]))[0],
            KS_PROJ_CHANGE
        );
    }
}
