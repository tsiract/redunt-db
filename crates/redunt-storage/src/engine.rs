//! The `StorageEngine` / `Store` trait (ADR-001, `storage-engine.md` §3).
//!
//! The substrate is an **ordered key-value store of opaque byte strings** behind a
//! minimal trait, so the logical record and index layers never see a substrate
//! type. Capabilities (Phase 0/1): ordered `get`, bounded ordered range/prefix
//! `scan`, an atomic multi-key `commit`, a consistent read `snapshot`, and
//! best-effort `stats`.
//!
//! ## Prototype limitation
//!
//! `scan` materialises up to `RangeSpec::limit` entries into a `Vec` rather than
//! returning a borrowing iterator. This bounds memory for prototype-scale runs but
//! is not the final design; it is documented in `.checkpoint.md`.

use crate::error::Result;

/// A best-effort statistic. `None` means "this backend cannot report it" —
/// never a fabricated zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Number of live key-value entries, if known.
    pub entries: Option<u64>,
    /// On-disk / logical byte footprint, if known.
    pub bytes: Option<u64>,
}

/// A half-open key range `[start, end)` with an entry cap, optionally reversed.
#[derive(Clone, Debug)]
pub struct RangeSpec {
    /// Inclusive lower bound.
    pub start: Vec<u8>,
    /// Exclusive upper bound; `None` means "to the end of the keyspace".
    pub end: Option<Vec<u8>>,
    /// Maximum number of entries to return.
    pub limit: usize,
}

impl RangeSpec {
    /// A forward range with an explicit exclusive end and a cap.
    pub fn bounded(start: Vec<u8>, end: Vec<u8>, limit: usize) -> Self {
        RangeSpec {
            start,
            end: Some(end),
            limit,
        }
    }

    /// Every key at or after `start`, up to `limit` entries.
    pub fn from(start: Vec<u8>, limit: usize) -> Self {
        RangeSpec {
            start,
            end: None,
            limit,
        }
    }
}

/// One mutation in a [`WriteBatch`].
#[derive(Clone, Debug)]
pub(crate) enum WriteOp {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
}

/// A set of mutations applied atomically by [`StorageEngine::commit`].
#[derive(Clone, Debug, Default)]
pub struct WriteBatch {
    ops: Vec<WriteOp>,
}

impl WriteBatch {
    /// An empty batch.
    pub fn new() -> Self {
        WriteBatch { ops: Vec::new() }
    }

    /// Queue a key/value insertion.
    pub fn put(&mut self, key: Vec<u8>, value: Vec<u8>) {
        self.ops.push(WriteOp::Put(key, value));
    }

    /// Queue a key deletion.
    pub fn delete(&mut self, key: Vec<u8>) {
        self.ops.push(WriteOp::Delete(key));
    }

    /// Number of queued operations.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &WriteOp> {
        self.ops.iter()
    }

    /// Read-only inspection of the queued mutations as `(key, Some(value))` for a
    /// put and `(key, None)` for a delete.
    ///
    /// This is the deliberate, non-invasive seam used by **decorating** engines
    /// (e.g. the projection engine's committed-change tracker, ADR-006) to derive a
    /// durable change feed from a source commit *within the same atomic batch*,
    /// without the source transaction manager knowing a projection exists. It does
    /// not expose the private `WriteOp` type or allow mutation.
    pub fn iter_ops(&self) -> impl Iterator<Item = (&[u8], Option<&[u8]>)> {
        self.ops.iter().map(|op| match op {
            WriteOp::Put(k, v) => (k.as_slice(), Some(v.as_slice())),
            WriteOp::Delete(k) => (k.as_slice(), None),
        })
    }
}

/// A consistent, point-in-time read view over the store.
pub trait ReadView: Send + Sync {
    /// Read the value for `key` as of this view.
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>>;

    /// Ordered scan of `range` as of this view.
    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>>;
}

/// An ordered, transactional key-value substrate (ADR-001).
pub trait StorageEngine: Send + Sync {
    /// Read the latest committed value for `key`.
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>>;

    /// Ordered scan over the latest committed state.
    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>>;

    /// Atomically and durably apply `batch`; returns a monotonically increasing
    /// commit sequence number (used to assign valid `CommitTs`).
    fn commit(&self, batch: WriteBatch) -> Result<u64>;

    /// Capture a consistent read view of the current state.
    fn snapshot(&self) -> Result<Box<dyn ReadView>>;

    /// Best-effort statistics (never fabricated).
    fn stats(&self) -> Result<Stats>;

    /// Force durability to the OS/device boundary.
    fn flush(&self) -> Result<()>;

    /// Human-readable backend name for reports.
    fn backend(&self) -> &'static str;
}

/// A shared reference to a [`StorageEngine`] is itself a [`StorageEngine`].
///
/// This lets an owner such as the projection engine borrow the same substrate that
/// a transaction manager owns (ADR-006) without taking ownership or cloning a
/// non-`Clone` backend, so both operate on one committed state.
impl<S: StorageEngine + ?Sized> StorageEngine for &S {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        (**self).get(key)
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        (**self).scan(range)
    }

    fn commit(&self, batch: WriteBatch) -> Result<u64> {
        (**self).commit(batch)
    }

    fn snapshot(&self) -> Result<Box<dyn ReadView>> {
        (**self).snapshot()
    }

    fn stats(&self) -> Result<Stats> {
        (**self).stats()
    }

    fn flush(&self) -> Result<()> {
        (**self).flush()
    }

    fn backend(&self) -> &'static str {
        (**self).backend()
    }
}

impl<S: StorageEngine> StorageEngine for std::sync::Arc<S> {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        (**self).get(key)
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        (**self).scan(range)
    }

    fn commit(&self, batch: WriteBatch) -> Result<u64> {
        (**self).commit(batch)
    }

    fn snapshot(&self) -> Result<Box<dyn ReadView>> {
        (**self).snapshot()
    }

    fn stats(&self) -> Result<Stats> {
        (**self).stats()
    }

    fn flush(&self) -> Result<()> {
        (**self).flush()
    }

    fn backend(&self) -> &'static str {
        (**self).backend()
    }
}
