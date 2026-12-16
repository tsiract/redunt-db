//! Physical projection engine (Milestone M4).

use redunt_storage::engine::StorageEngine;

/// Synchronisation mode for incremental maintenance.
pub enum SyncMode {
    /// Apply the projection delta in the SAME WriteBatch as the source commit.
    Sync,
    /// Apply post-commit in bounded batches.
    Async,
    /// Apply lazily/deferred in bounded batches.
    Deferred,
}

/// Backfill statistics.
#[derive(Debug, Default, Clone)]
pub struct BuildStats {
    /// Rows materialised during the backfill.
    pub rows: u64,
}

/// Outcome of a maintenance pass.
#[derive(Debug, Default, Clone)]
pub struct MaintenanceOutcome {
    /// Number of change events applied.
    pub applied: u64,
}

/// The physical projection engine.
pub struct ProjectionEngine<S: StorageEngine> {
    #[allow(dead_code)]
    engine: S,
}
