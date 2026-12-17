//! Record identifiers (ADR-002).
//!
//! A [`RecordId`] is a UUIDv7: globally unique, time-ordered, and stored as a
//! fixed 16-byte value at a known offset in the record header.

use uuid::Uuid;

/// A 128-bit UUIDv7 record identifier.
///
/// Wraps [`uuid::Uuid`] in a newtype so identifiers are never confused with other
/// 16-byte values across crate boundaries (dev standards, `PLAN.md` §16).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordId(Uuid);

impl RecordId {
    /// Generate a new time-ordered UUIDv7 identifier.
    pub fn new_v7() -> Self {
        RecordId(Uuid::now_v7())
    }

    /// Wrap an existing UUID.
    pub fn from_uuid(uuid: Uuid) -> Self {
        RecordId(uuid)
    }

    /// Build from raw big-endian bytes.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        RecordId(Uuid::from_bytes(bytes))
    }

    /// The raw 16 big-endian bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        self.0.as_bytes()
    }

    /// The underlying UUID.
    pub fn to_uuid(&self) -> Uuid {
        self.0
    }
}

impl std::fmt::Debug for RecordId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RecordId({})", self.0)
    }
}

impl std::fmt::Display for RecordId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v7_ids_are_time_ordered() {
        let a = RecordId::new_v7();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = RecordId::new_v7();
        assert!(
            a < b,
            "UUIDv7 ids should be monotonically increasing in time"
        );
        assert_eq!(a.as_bytes().len(), 16);
    }
}
