//! Stable, dependency-free hashing primitives for partitioning.
//!
//! Routing must be **deterministic and reproducible across processes and
//! restarts**, so the placement hash is a documented, fixed algorithm (FNV-1a
//! with a SplitMix64 finalizer) rather than a dependency whose output could
//! change between versions. None of it is cryptographic — collisions only mean
//! an extra placement comparison, never a correctness failure.

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a (64-bit) over a byte slice.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// The SplitMix64 finalizer (public-domain mixing from the SplitMix64 generator).
///
/// Provides strong avalanche so that a one-bit change in the input flips ~half
/// the output bits — needed so rendezvous scores are well spread.
pub fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The canonical 64-bit hash of a byte slice: FNV-1a followed by the SplitMix64
/// finalizer.
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    mix64(fnv1a_64(bytes))
}

/// Combine two 64-bit values, a seed, and a tag into one well-mixed hash.
///
/// Used for rendezvous scores: the tag separates families of scores (e.g. owner
/// vs. replica selection) that would otherwise share inputs.
pub fn hash2(a: u64, b: u64, seed: u64, tag: u64) -> u64 {
    let mut buf = [0u8; 32];
    buf[0..8].copy_from_slice(&a.to_le_bytes());
    buf[8..16].copy_from_slice(&b.to_le_bytes());
    buf[16..24].copy_from_slice(&seed.to_le_bytes());
    buf[24..32].copy_from_slice(&tag.to_le_bytes());
    hash_bytes(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_matches_reference() {
        // Known FNV-1a 64-bit vectors.
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn mix_avalanches() {
        // A one-bit input change should flip many output bits.
        let a = mix64(1);
        let b = mix64(2);
        assert_ne!(a, b);
        assert!((a ^ b).count_ones() > 10);
    }

    #[test]
    fn hash2_separates_tag_and_inputs() {
        assert_ne!(hash2(1, 2, 0, 0), hash2(1, 2, 0, 1));
        assert_ne!(hash2(1, 2, 0, 0), hash2(2, 1, 0, 0));
        assert_ne!(hash2(1, 2, 0, 0), hash2(1, 2, 1, 0));
        // Deterministic.
        assert_eq!(hash2(7, 9, 3, 5), hash2(7, 9, 3, 5));
    }
}
