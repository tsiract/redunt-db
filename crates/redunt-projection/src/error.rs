//! The projection engine error model.
//!
//! Errors are typed and carry enough context to be actionable, mirroring the
//! `redunt-tx` error style. Nothing here is a placeholder: every variant is
//! produced by an actual code path (see the crate modules and tests).

use thiserror::Error;

/// A projection-engine failure.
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
    /// A projection (or one of its versions) does not exist.
    #[error("projection not found: {0}")]
    NotFound(String),
    /// A projection name/id already exists.
    #[error("projection already exists: {0}")]
    AlreadyExists(String),
    /// The definition failed typed validation (see the message for the rule).
    #[error("invalid projection definition: {0}")]
    InvalidDefinition(String),
    /// A dependency cycle was detected among projections.
    #[error("projection dependency cycle: {0}")]
    Cycle(String),
    /// A lifecycle transition was refused (e.g. build of a non-`DEFINED` projection).
    #[error("invalid projection lifecycle: {0}")]
    InvalidState(String),
    /// Stored catalog/state bytes could not be decoded.
    #[error("corrupt projection metadata: {0}")]
    Corrupt(String),
    /// A requested feature is explicitly out of M4 scope.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// An incremental update failed and was recorded as a retryable failure.
    #[error("projection update failed: {0}")]
    UpdateFailed(String),
}

/// The crate `Result` alias.
pub type Result<T> = std::result::Result<T, Error>;
