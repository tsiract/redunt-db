//! Phase 0 index kinds over the canonical [`IndexKey`](crate::IndexKey)
//! (ADR-004 IDX-2/IDX-4).
//!
//! Indexes are **independent storage structures** maintained at commit time
//! (IDX-4): a write path builds the record version *and* the affected index
//! entries into one [`WriteBatch`], so a crash cannot leave them divergent. The
//! read paths here only ever see opaque canonical key bytes, so indexes are
//! independent of the record encoding (`indexing.md` §2).
//!
//! ## Entry layout
//!
//! ```text
//! 0x02 || index_id(varint) || <canonical key bytes> || record_id(16 bytes) -> value
//! ```
//!
//! Appending the 16-byte record id makes every entry unique and lets one
//! prefix/range scan recover both the key and the owning record id.

use redunt_core::codec::write_uvarint;
use redunt_core::RecordId;
use redunt_storage::keyspace::{prefix_upper_bound, KS_INDEX};
use redunt_storage::{RangeSpec, StorageEngine, WriteBatch};

use crate::error::{Error, Result};

/// Width of the trailing record id in an index entry.
const RECORD_ID_LEN: usize = 16;

fn index_prefix(index_id: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + 5);
    key.push(KS_INDEX);
    write_uvarint(&mut key, index_id);
    key
}

/// The Phase 0 index kinds (ADR-004 IDX-2/IDX-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    /// Hash table over canonical key bytes; equality only.
    Hash,
    /// B-tree over canonical key bytes; range, ordered scan, and prefix scan.
    /// Also serves the primary id index and composite/covering indexes.
    Ordered,
}

/// The commit-time maintenance surface shared by every index kind (IDX-4).
///
/// Reads are intentionally *not* on this trait: a hash probe and an ordered scan
/// return different shapes, so each kind keeps its own typed read functions.
///
/// [`entry`](Index::entry) is the **single source** of an index's physical entry
/// layout. [`put`](Index::put)/[`delete`](Index::delete) are provided in terms of
/// it, and a commit-time caller that writes the entry into the transaction's
/// write-ahead log (rather than straight into a [`WriteBatch`]) can use `entry`
/// to obtain the exact `(entry_key, value)` bytes — so the on-disk layout is
/// defined once and cannot drift between the WAL and the substrate.
pub trait Index {
    /// The stable numeric id of this index (namespaces its entries).
    fn id(&self) -> u64;
    /// The kind discriminator.
    fn kind(&self) -> IndexKind;
    /// The physical `(entry_key, value)` this index stores for `(key, rec)`.
    fn entry(&self, key: &[u8], rec: &RecordId) -> (Vec<u8>, Vec<u8>);
    /// Queue the index entry for `(key, rec)` into `batch`.
    fn put(&self, batch: &mut WriteBatch, key: &[u8], rec: &RecordId) {
        let (entry_key, value) = self.entry(key, rec);
        batch.put(entry_key, value);
    }
    /// Queue deletion of the index entry for `(key, rec)` into `batch`.
    fn delete(&self, batch: &mut WriteBatch, key: &[u8], rec: &RecordId) {
        let (entry_key, _value) = self.entry(key, rec);
        batch.delete(entry_key);
    }
}

/// An ordered index (ADR-004): the primary id index, single-field range index,
/// composite index, and covering index are all this structure.
#[derive(Clone, Debug)]
pub struct OrderedIndex {
    id: u64,
}

impl OrderedIndex {
    /// A new ordered index with the given id.
    pub fn new(id: u64) -> Self {
        OrderedIndex { id }
    }

    /// The index id.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The entry-key prefix shared by all entries of this index.
    pub fn prefix(&self) -> Vec<u8> {
        index_prefix(self.id)
    }

    /// The full entry key for one `(canonical key, record id)` pair.
    pub fn entry_key(&self, key: &[u8], rec: &RecordId) -> Vec<u8> {
        let mut k = self.prefix();
        k.extend_from_slice(key);
        k.extend_from_slice(rec.as_bytes());
        k
    }

    /// Queue a covering entry (index-only reads store extra columns as the value).
    pub fn put_covering(&self, batch: &mut WriteBatch, key: &[u8], rec: &RecordId, cover: &[u8]) {
        batch.put(self.entry_key(key, rec), cover.to_vec());
    }

    /// A bounded scan over entries whose canonical key begins with `part`.
    ///
    /// Serves both equality (when `part` is a full key) and leftmost-prefix
    /// composite scans; callers filter on exact key length when they need equality.
    pub fn prefix_range(&self, part: &[u8], limit: usize) -> RangeSpec {
        let mut start = self.prefix();
        start.extend_from_slice(part);
        match prefix_upper_bound(&start) {
            Some(end) => RangeSpec::bounded(start, end, limit),
            None => RangeSpec::from(start, limit),
        }
    }

    /// A range scan over canonical keys in `[start, end)`.
    pub fn key_range(&self, start: &[u8], end: Option<&[u8]>, limit: usize) -> RangeSpec {
        let prefix = self.prefix();
        let mut lower = prefix.clone();
        lower.extend_from_slice(start);
        let upper = match end {
            Some(end) => {
                let mut e = prefix.clone();
                e.extend_from_slice(end);
                Some(e)
            }
            None => prefix_upper_bound(&prefix),
        };
        match upper {
            Some(end) => RangeSpec::bounded(lower, end, limit),
            None => RangeSpec::from(lower, limit),
        }
    }
}

impl Index for OrderedIndex {
    fn id(&self) -> u64 {
        self.id
    }

    fn kind(&self) -> IndexKind {
        IndexKind::Ordered
    }

    fn entry(&self, key: &[u8], rec: &RecordId) -> (Vec<u8>, Vec<u8>) {
        (self.entry_key(key, rec), Vec::new())
    }
}

/// A hash index (ADR-004): equality only, via a 64-bit hash of the canonical key.
#[derive(Clone, Debug)]
pub struct HashIndex {
    id: u64,
}

impl HashIndex {
    /// A new hash index with the given id.
    pub fn new(id: u64) -> Self {
        HashIndex { id }
    }

    /// The index id.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The entry-key prefix shared by all entries of this index.
    pub fn prefix(&self) -> Vec<u8> {
        index_prefix(self.id)
    }

    /// The full entry key for one `(canonical key, record id)` pair. The full key
    /// is stored as the value so a probe can reject hash collisions.
    fn entry_key(&self, key: &[u8], rec: &RecordId) -> Vec<u8> {
        let mut k = self.prefix();
        k.extend_from_slice(&fnv1a_64(key).to_be_bytes());
        k.extend_from_slice(rec.as_bytes());
        k
    }
}

impl Index for HashIndex {
    fn id(&self) -> u64 {
        self.id
    }

    fn kind(&self) -> IndexKind {
        IndexKind::Hash
    }

    fn entry(&self, key: &[u8], rec: &RecordId) -> (Vec<u8>, Vec<u8>) {
        (self.entry_key(key, rec), key.to_vec())
    }
}

/// The canonical key for the primary id index: the raw 16-byte UUIDv7.
///
/// UUIDv7 bytes are big-endian and time-ordered (ADR-002), so an [`OrderedIndex`]
/// over them gives point lookup by id and time-correlated id order for free.
pub fn primary_id_key(rec: &RecordId) -> Vec<u8> {
    rec.as_bytes().to_vec()
}

/// A stable, dependency-free 64-bit hash (FNV-1a). Not cryptographic; collisions
/// are handled by storing and verifying the full key.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Split an entry key into its `(canonical key, record id)` parts.
fn split_entry(prefix_len: usize, entry: &[u8]) -> Result<(Vec<u8>, RecordId)> {
    if entry.len() < prefix_len + RECORD_ID_LEN {
        return Err(Error::InvalidKey(format!(
            "index entry too short: {} bytes",
            entry.len()
        )));
    }
    let rec_off = entry.len() - RECORD_ID_LEN;
    let key = entry[prefix_len..rec_off].to_vec();
    let mut id = [0u8; RECORD_ID_LEN];
    id.copy_from_slice(&entry[rec_off..]);
    Ok((key, RecordId::from_bytes(id)))
}

/// Equality lookup on an ordered index: entries whose canonical key equals `key`.
pub fn ordered_lookup<S: StorageEngine>(
    engine: &S,
    index: &OrderedIndex,
    key: &[u8],
) -> Result<Vec<RecordId>> {
    let prefix_len = index.prefix().len();
    let spec = index.prefix_range(key, usize::MAX);
    let mut out = Vec::new();
    for (entry, _value) in engine.scan(&spec)? {
        let (found, id) = split_entry(prefix_len, &entry)?;
        if found == key {
            out.push(id);
        }
    }
    Ok(out)
}

/// Ordered range scan: canonical keys in `[start, end)`, up to `limit` entries.
pub fn ordered_range<S: StorageEngine>(
    engine: &S,
    index: &OrderedIndex,
    start: &[u8],
    end: Option<&[u8]>,
    limit: usize,
) -> Result<Vec<(Vec<u8>, RecordId)>> {
    let prefix_len = index.prefix().len();
    let spec = index.key_range(start, end, limit);
    let mut out = Vec::new();
    for (entry, _value) in engine.scan(&spec)? {
        out.push(split_entry(prefix_len, &entry)?);
    }
    Ok(out)
}

/// Leftmost-prefix scan: entries whose canonical key begins with `part`.
///
/// This is how a composite index serves a query on leading components only; the
/// results are ordered by the remaining components.
pub fn ordered_prefix_scan<S: StorageEngine>(
    engine: &S,
    index: &OrderedIndex,
    part: &[u8],
    limit: usize,
) -> Result<Vec<(Vec<u8>, RecordId)>> {
    let prefix_len = index.prefix().len();
    let spec = index.prefix_range(part, limit);
    let mut out = Vec::new();
    for (entry, _value) in engine.scan(&spec)? {
        out.push(split_entry(prefix_len, &entry)?);
    }
    Ok(out)
}

/// Equality lookup on a hash index. Hashes the key, scans the one hash bucket,
/// and verifies the stored full key to reject collisions.
pub fn hash_lookup<S: StorageEngine>(
    engine: &S,
    index: &HashIndex,
    key: &[u8],
) -> Result<Vec<RecordId>> {
    let prefix = index.prefix();
    let prefix_len = prefix.len();
    let mut start = prefix.clone();
    start.extend_from_slice(&fnv1a_64(key).to_be_bytes());
    let spec = match prefix_upper_bound(&start) {
        Some(end) => RangeSpec::bounded(start, end, usize::MAX),
        None => RangeSpec::from(start, usize::MAX),
    };
    let mut out = Vec::new();
    for (entry, value) in engine.scan(&spec)? {
        if value == key {
            let (_hash, id) = split_entry(prefix_len, &entry)?;
            out.push(id);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_key::{Direction, IndexKey};
    use redunt_core::Value;
    use redunt_storage::MemoryStore;

    fn commit_puts<F: FnOnce(&mut WriteBatch)>(engine: &MemoryStore, f: F) {
        let mut batch = WriteBatch::new();
        f(&mut batch);
        engine.commit(batch).unwrap();
    }

    #[test]
    fn ordered_insert_and_lookup() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(1);
        let id = RecordId::new_v7();
        commit_puts(&engine, |b| index.put(b, b"ada", &id));
        assert_eq!(ordered_lookup(&engine, &index, b"ada").unwrap(), vec![id]);
        assert!(ordered_lookup(&engine, &index, b"grace")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn ordered_range_is_sorted_and_bounded() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(2);
        let ids: Vec<RecordId> = (0..5).map(|_| RecordId::new_v7()).collect();
        commit_puts(&engine, |b| {
            for (i, id) in ids.iter().enumerate() {
                index.put(b, &[b'a' + i as u8], id);
            }
        });
        let scanned = ordered_range(&engine, &index, b"b", None, 10).unwrap();
        let keys: Vec<Vec<u8>> = scanned.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(
            keys,
            vec![b"b".to_vec(), b"c".to_vec(), b"d".to_vec(), b"e".to_vec()]
        );
        // Limit is honored.
        let limited = ordered_range(&engine, &index, b"a", None, 2).unwrap();
        assert_eq!(limited.len(), 2);
    }

    #[test]
    fn composite_prefix_scan_orders_by_trailing_component() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(3);
        let mk = |region: i64, name: &str| -> Vec<u8> {
            let mut k = IndexKey::new();
            k.push(&Value::Int(region)).unwrap();
            k.push(&Value::String(name.into())).unwrap();
            k.into_bytes()
        };
        let a = RecordId::new_v7();
        let b = RecordId::new_v7();
        let c = RecordId::new_v7();
        commit_puts(&engine, |wb| {
            index.put(wb, &mk(1, "x"), &a);
            index.put(wb, &mk(1, "y"), &b);
            index.put(wb, &mk(2, "a"), &c);
        });
        // Prefix scan over the leading region component only.
        let mut part = IndexKey::new();
        part.push(&Value::Int(1)).unwrap();
        let scanned = ordered_prefix_scan(&engine, &index, part.as_bytes(), 10).unwrap();
        assert_eq!(scanned.len(), 2, "only region 1 entries");
        // Ordered by the trailing string component: "x" before "y".
        let names: Vec<String> = scanned
            .iter()
            .map(|(k, _)| {
                let comps = crate::index_key::decode_components(k).unwrap();
                match &comps[1].0 {
                    Value::String(s) => s.clone(),
                    other => panic!("expected string, got {other:?}"),
                }
            })
            .collect();
        assert_eq!(names, vec!["x".to_string(), "y".to_string()]);
    }

    #[test]
    fn hash_lookup_hits_and_misses() {
        let engine = MemoryStore::new();
        let index = HashIndex::new(4);
        let id = RecordId::new_v7();
        commit_puts(&engine, |b| index.put(b, b"ada", &id));
        assert_eq!(hash_lookup(&engine, &index, b"ada").unwrap(), vec![id]);
        assert!(hash_lookup(&engine, &index, b"grace").unwrap().is_empty());
    }

    #[test]
    fn primary_id_index_is_time_ordered() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(5);
        let mut ids = Vec::new();
        for _ in 0..8 {
            let id = RecordId::new_v7();
            ids.push(id);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        commit_puts(&engine, |b| {
            for id in &ids {
                index.put(b, &primary_id_key(id), id);
            }
        });
        let scanned = ordered_range(&engine, &index, &[], None, 100).unwrap();
        let scanned_ids: Vec<RecordId> = scanned.iter().map(|(_, id)| *id).collect();
        assert_eq!(scanned_ids, ids, "UUIDv7 ids scan in creation order");
    }

    #[test]
    fn delete_removes_entry() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(6);
        let id = RecordId::new_v7();
        commit_puts(&engine, |b| index.put(b, b"k", &id));
        commit_puts(&engine, |b| index.delete(b, b"k", &id));
        assert!(ordered_lookup(&engine, &index, b"k").unwrap().is_empty());
    }

    #[test]
    fn composite_range_is_half_open_and_sorted() {
        // Composite canonical keys: [region: Int, name: String].
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(20);
        let mk = |region: i64, name: &str| -> Vec<u8> {
            let mut k = IndexKey::new();
            k.push(&Value::Int(region)).unwrap();
            k.push(&Value::String(name.into())).unwrap();
            k.into_bytes()
        };
        let region_rows = [
            (1i64, "a"),
            (1, "b"),
            (2, "a"),
            (2, "b"),
            (3, "a"),
            (3, "b"),
        ];
        commit_puts(&engine, |b| {
            for (r, n) in region_rows {
                index.put(b, &mk(r, n), &RecordId::new_v7());
            }
        });

        // Half-open range [ (2,"a"), (3,"a") ) excludes its upper bound.
        let start = mk(2, "a");
        let end = mk(3, "a");
        let scanned = ordered_range(&engine, &index, &start, Some(&end), 100).unwrap();
        let got: Vec<(i64, String)> = scanned
            .iter()
            .map(|(k, _)| {
                let comps = crate::index_key::decode_components(k).unwrap();
                match (&comps[0].0, &comps[1].0) {
                    (Value::Int(r), Value::String(n)) => (*r, n.clone()),
                    other => panic!("unexpected component pair {other:?}"),
                }
            })
            .collect();
        assert_eq!(got, vec![(2, "a".to_string()), (2, "b".to_string())]);

        // An unbounded upper end returns every remaining key in order.
        let all = ordered_range(&engine, &index, &mk(2, "a"), None, 100).unwrap();
        let names: Vec<String> = all
            .iter()
            .map(
                |(k, _)| match &crate::index_key::decode_components(k).unwrap()[1].0 {
                    Value::String(n) => n.clone(),
                    other => panic!("expected string, got {other:?}"),
                },
            )
            .collect();
        assert_eq!(
            names,
            vec![
                "a".to_string(),
                "b".to_string(),
                "a".to_string(),
                "b".to_string()
            ]
        );
    }

    #[test]
    fn covering_entry_roundtrips_value() {
        let engine = MemoryStore::new();
        let index = OrderedIndex::new(7);
        let id = RecordId::new_v7();
        commit_puts(&engine, |b| index.put_covering(b, b"k", &id, b"payload"));
        let spec = index.prefix_range(b"k", 10);
        let entries = engine.scan(&spec).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, b"payload".to_vec());
    }

    #[test]
    fn kinds_are_distinct() {
        assert_eq!(OrderedIndex::new(1).kind(), IndexKind::Ordered);
        assert_eq!(HashIndex::new(1).kind(), IndexKind::Hash);
        assert_eq!(OrderedIndex::new(1).id(), 1);
        assert_eq!(std::mem::size_of::<Direction>(), 1);
    }
}
