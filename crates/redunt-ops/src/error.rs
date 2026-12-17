//! Errors for the operational tooling (WS10/M10).
//!
//! Only backup/restore can fail in this crate (metrics, health, and inspection
//! rendering are total). A corrupt or truncated archive is always a hard error,
//! never a silent partial restore.

/// An operational-tooling error.
#[derive(Debug, thiserror::Error)]
pub enum OpsError {
    /// A filesystem or stream I/O failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The backup source is not a directory.
    #[error("not a directory: {0}")]
    NotADirectory(String),
    /// The archive did not begin with the backup magic bytes.
    #[error("not a ReduntDB backup archive")]
    NotAnArchive,
    /// The archive's format version is not supported.
    #[error("unsupported archive version: {0}")]
    UnsupportedVersion(u8),
    /// The archive ended in the middle of an entry (truncated/corrupt).
    #[error("corrupt archive: unexpected end while reading {what}")]
    CorruptArchive {
        /// Which part of the entry was being read.
        what: &'static str,
    },
    /// A stored file's checksum did not match its content.
    #[error("checksum mismatch restoring {path}")]
    ChecksumMismatch {
        /// The archive-relative path whose content failed verification.
        path: String,
    },
    /// An entry's stored path was absolute or contained `..` (path traversal).
    #[error("unsafe path in archive: {0}")]
    UnsafePath(String),
    /// An entry's stored path was not valid UTF-8 or was implausibly long.
    #[error("malformed path in archive")]
    MalformedPath,
}

/// Convenience result for operational-tooling operations.
pub type Result<T> = std::result::Result<T, OpsError>;
