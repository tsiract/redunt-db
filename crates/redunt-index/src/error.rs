//! Structured errors for the indexing layer.

use thiserror::Error;

/// Errors returned by the indexing layer.
#[derive(Debug, Error)]
pub enum Error {
    /// An error from the core record model.
    #[error("core error: {0}")]
    Core(#[from] redunt_core::Error),

    /// An error from the storage layer.
    #[error("storage error: {0}")]
    Storage(#[from] redunt_storage::Error),

    /// A value type cannot be part of an index key (e.g. bounded JSON).
    #[error("value type is not indexable: {0}")]
    UnsupportedType(String),

    /// A key could not be decoded (corruption or a definition mismatch).
    #[error("invalid index key: {0}")]
    InvalidKey(String),

    /// The caller referenced an index id that is not registered.
    #[error("unknown index id: {0}")]
    UnknownIndex(u64),
}

/// Convenience alias for index results.
pub type Result<T> = std::result::Result<T, Error>;
