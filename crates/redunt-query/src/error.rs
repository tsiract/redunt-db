//! Structured errors for the query-execution layer.
//!
//! Nothing here is a placeholder: every variant is produced by a real code path
//! (see the crate modules and tests). In particular a request for an unsupported
//! capability fails **loudly** (`Error::Unsupported`) rather than silently returning
//! wrong or partial results (`query-execution.md` QE-6).

use thiserror::Error;

/// A query-execution failure.
#[derive(Debug, Error)]
pub enum Error {
    /// A `redunt-core` codec/record error.
    #[error("core: {0}")]
    Core(#[from] redunt_core::Error),
    /// A `redunt-storage` substrate error.
    #[error("storage: {0}")]
    Storage(#[from] redunt_storage::Error),
    /// A `redunt-index` error.
    #[error("index: {0}")]
    Index(#[from] redunt_index::Error),
    /// The query spec is malformed (e.g. sorting on a column that cannot be ordered).
    #[error("invalid query: {0}")]
    InvalidQuery(String),
    /// The query asks for something explicitly out of Phase 0 scope.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A resource ceiling was hit (rows scanned/returned, groups, bytes, or scan cap).
    #[error("resource limit exceeded: {0}")]
    ResourceLimit(String),
    /// The query exceeded its deadline.
    #[error("query timed out")]
    Timeout,
    /// A resumed cursor token could not be decoded or is inconsistent with the query.
    #[error("invalid cursor: {0}")]
    InvalidCursor(String),
}

/// The crate `Result` alias.
pub type Result<T> = std::result::Result<T, Error>;
