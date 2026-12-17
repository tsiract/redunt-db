//! Structured errors for the transaction layer.
//!
//! Every fallible transaction operation returns [`Result`]; the layer never
//! `unwrap()`/`expect()`s on a production path (`PLAN.md` §16). Conflict aborts are
//! a *normal* outcome (optimistic concurrency control), not a bug: they are
//! reported as [`TxError::Conflict`] and the caller retries.

use thiserror::Error;

/// Errors returned by the transaction layer.
#[derive(Debug, Error)]
pub enum TxError {
    /// An error bubbled up from the storage engine / MVCC record layer.
    #[error("storage error: {0}")]
    Storage(#[from] redunt_storage::Error),

    /// An error bubbled up from the core record model (encode/decode/schema).
    #[error("core error: {0}")]
    Core(#[from] redunt_core::Error),

    /// An error bubbled up while maintaining a secondary index at commit time —
    /// most commonly a value with no order-preserving encoding being written to an
    /// indexed column (ADR-004 IDX-7: JSON is not indexable).
    #[error("index maintenance error: {0}")]
    Index(#[from] redunt_index::Error),

    /// A filesystem error while reading/appending the write-ahead log.
    #[error("wal io error: {0}")]
    Io(#[from] std::io::Error),

    /// A persisted secondary-index definition in the catalog was malformed, or an
    /// index DDL request was invalid (e.g. an index with no columns).
    #[error("index catalog error: {0}")]
    Catalog(String),

    /// `insert` targeted a record that already has a live version.
    #[error("record already exists: table {table_id} id {record_id}")]
    AlreadyExists {
        /// Logical table of the record.
        table_id: u64,
        /// The record's UUIDv7 identity.
        record_id: String,
    },

    /// `update`/`delete` targeted a record with no live version.
    #[error("record not found: table {table_id} id {record_id}")]
    NotFound {
        /// Logical table of the record.
        table_id: u64,
        /// The record's UUIDv7 identity.
        record_id: String,
    },

    /// Optimistic validation failed: another transaction committed a new version
    /// of a key this transaction also wrote, after this transaction's snapshot.
    #[error(
        "write-write conflict: table {table_id} id {record_id} \
         (snapshot {snapshot_ts} < latest committed {latest_ts})"
    )]
    Conflict {
        /// Logical table of the conflicting record.
        table_id: u64,
        /// The conflicting record's UUIDv7 identity.
        record_id: String,
        /// The snapshot boundary the aborted transaction read at.
        snapshot_ts: u64,
        /// The later commit timestamp that caused the conflict.
        latest_ts: u64,
    },

    /// A WAL frame in the *middle* of the log failed its integrity check — an
    /// unrecoverable corruption (`recovery.md` §4: a mid-log corruption is a hard
    /// error, not a tail to drop).
    #[error("write-ahead log corrupt at byte offset {offset}: {reason}")]
    WalCorrupt {
        /// Byte offset of the first frame that failed validation.
        offset: u64,
        /// Why the frame was rejected.
        reason: String,
    },

    /// The WAL header carries a format version this build does not understand.
    #[error("unsupported write-ahead log format version {0}")]
    WalVersion(u16),

    /// A WAL frame declared a payload length outside the accepted bound.
    #[error("write-ahead log frame declares invalid payload length {0}")]
    WalInvalidLength(u64),

    /// A WAL frame's payload had a matching CRC but could not be decoded.
    #[error("write-ahead log record is malformed: {0}")]
    WalMalformed(String),

    /// The write-ahead log file existed but its magic did not match ReduntDB's.
    #[error("write-ahead log has a bad magic header (not a ReduntDB WAL)")]
    WalBadMagic,

    /// A transaction operation was attempted after the transaction was consumed
    /// by commit/rollback.
    #[error("transaction {0} is already closed")]
    TxClosed(u64),
}

/// Convenience alias for transaction results.
pub type Result<T> = std::result::Result<T, TxError>;
