//! Structured errors for the storage layer.
//!
//! The storage layer never `unwrap()`/`expect()` on production paths
//! (`PLAN.md` §16): every fallible operation returns [`Result`].

use thiserror::Error;

/// Errors returned by the storage layer.
#[derive(Debug, Error)]
pub enum Error {
    /// An error bubbled up from the core record model.
    #[error("core error: {0}")]
    Core(#[from] redunt_core::Error),

    /// The redb backend reported an error (carried as text to keep the
    /// substrate type from leaking into the trait surface, ADR-001).
    #[error("redb backend error: {0}")]
    Redb(String),

    /// An I/O error while measuring or manipulating the store.
    #[error("storage io error: {0}")]
    Io(#[from] std::io::Error),

    /// A key could not be decoded or was malformed.
    #[error("invalid key: {0}")]
    InvalidKey(String),

    /// A logical operation referenced a record that does not exist.
    #[error("record not found: {0}")]
    NotFound(String),
}

/// Convenience alias for storage results.
pub type Result<T> = std::result::Result<T, Error>;
