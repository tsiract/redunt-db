//! Partition keys: how a record's logical key maps to a virtual partition, and
//! how **colocation** and **bucketing** are expressed.
//!
//! A partition key is the bytes that decide a record's virtual partition. The
//! mapping is `hash(key) % vp_count` — a modulo by the **fixed** virtual-partition
//! count, which is *independent of node count* (ADR-007). This is deliberately
//! **not** `hash(key) % node_count`: the node a VP lives on is decided afterwards
//! by stable placement (see [`crate::placement`]), so membership changes never
//! re-hash a key.

use crate::hash::hash_bytes;
use crate::ids::VpId;

/// The virtual partition that a partition key maps to, for a fixed `vp_count`.
///
/// Deterministic and independent of the node set: the same key always maps to the
/// same VP, on any cluster, at any time.
pub fn vp_for_key(key: &[u8], vp_count: u32) -> VpId {
    debug_assert!(vp_count > 0, "vp_count must be > 0");
    VpId((hash_bytes(key) % u64::from(vp_count)) as u32)
}

/// The bucket index (in `0..buckets`) for a child discriminator.
///
/// Used to split an oversized parent/tenant across `buckets` VPs: children are
/// assigned to a bucket by hashing their own discriminator, so a parent's
/// children fan out over buckets while each individual child stays in exactly one.
pub fn bucket_for(discriminator: &[u8], buckets: u32) -> u32 {
    debug_assert!(buckets > 0, "buckets must be > 0");
    (hash_bytes(discriminator) % u64::from(buckets)) as u32
}

/// A logical partition key.
///
/// Two records are **colocated** — routed to the same virtual partition and thus
/// the same owner — exactly when they share a [`PartitionKey`] (ADR-007 §6.1).
/// Colocation is what makes local transactions and local projection maintenance
/// possible: related records (an order and its items) share the key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PartitionKey(Vec<u8>);

impl PartitionKey {
    /// Build a partition key from raw bytes.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        PartitionKey(bytes.into())
    }

    /// Build a partition key from a string.
    pub fn from_str_key(s: &str) -> Self {
        PartitionKey(s.as_bytes().to_vec())
    }

    /// The raw key bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The virtual partition this key maps to.
    pub fn vp(&self, vp_count: u32) -> VpId {
        vp_for_key(&self.0, vp_count)
    }

    /// A bucketed variant: a distinct child key that deliberately lands in a
    /// *different* VP family, to spread an oversized parent/tenant (ADR-007 §6.2).
    ///
    /// The bucket is appended to the logical key, so different buckets produce
    /// different keys and (with overwhelming probability) different VPs. Passing
    /// the same bucket twice returns the same key, so a given child is stable.
    pub fn bucketed(&self, bucket: u32) -> PartitionKey {
        let mut bytes = self.0.clone();
        bytes.extend_from_slice(b"/b");
        bytes.extend_from_slice(&bucket.to_le_bytes());
        PartitionKey(bytes)
    }
}

impl From<&str> for PartitionKey {
    fn from(s: &str) -> Self {
        PartitionKey::from_str_key(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DEFAULT_VP_COUNT;

    #[test]
    fn keys_are_deterministic_and_in_range() {
        for k in ["a", "b", "user:1", "order:42", ""] {
            let vp = PartitionKey::from(k).vp(DEFAULT_VP_COUNT);
            assert_eq!(vp, PartitionKey::from(k).vp(DEFAULT_VP_COUNT));
            assert!(vp.get() < DEFAULT_VP_COUNT);
        }
    }

    #[test]
    fn same_key_colocates() {
        let a = PartitionKey::from_str_key("order:42");
        let b = PartitionKey::from_str_key("order:42");
        assert_eq!(a, b);
        assert_eq!(a.vp(64), b.vp(64));
    }

    #[test]
    fn keys_spread_across_vps() {
        // Distinct keys should not all collapse to one VP.
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..1000u32 {
            seen.insert(PartitionKey::from_str_key(&format!("k{i}")).vp(64).get());
        }
        assert!(seen.len() > 40, "poor spread: {} distinct VPs", seen.len());
    }

    #[test]
    fn bucketing_spreads_a_logical_key() {
        let logical = PartitionKey::from_str_key("tenant:big");
        let mut vps = std::collections::BTreeSet::new();
        for b in 0..8u32 {
            vps.insert(logical.bucketed(b).vp(4096).get());
        }
        // Different buckets must not all hash to the same VP.
        assert!(vps.len() > 1, "buckets collapsed to one VP");
        // A given bucket is stable.
        assert_eq!(logical.bucketed(3).vp(4096), logical.bucketed(3).vp(4096));
    }

    #[test]
    fn bucket_for_is_stable_and_in_range() {
        assert_eq!(bucket_for(b"item:9", 8), bucket_for(b"item:9", 8));
        assert!(bucket_for(b"item:9", 8) < 8);
    }
}
