//! Crash-injection points for the fault-injection harness (`PLAN.md` §11 Exp.3;
//! §20.6; `recovery.md` §12).
//!
//! A real process crash — not a panicking handler — is the only credible way to
//! demonstrate recovery, so the durability- and derivation-relevant paths expose
//! a handful of points at which a test can terminate the process with `abort()`
//! (SIGABRT). They live in `redunt-core` so that every such path names the same
//! set: the commit path (`redunt-tx`), the projection-maintenance path (driven by
//! `redunt-server`), and the operational backup path (`redunt-ops`).
//!
//! The points are inert unless the process was started with the `REDUNT_FAULT_POINT`
//! environment variable naming one of them, and the aborting behaviour is
//! compiled only under the `fault-inject` feature (enabled by `--all-features` in
//! `make check`, **off** in any production build). When the feature is disabled
//! [`fire`] is an inlined no-op, so it costs nothing on the real paths.

/// A boundary at which a crash test can terminate the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    /// Before a single byte of the transaction is written to the WAL.
    BeforeWalWrite,
    /// After the `Begin`/`Put`/`Delete` frames are written but **before** the
    /// `Commit` marker: the transaction is incomplete and must vanish.
    AfterWalBeginBeforeCommit,
    /// After the `Commit` marker is written and `fsync`ed, but before the batch is
    /// applied to the storage engine: recovery must complete the commit.
    AfterWalSyncBeforeApply,
    /// After the batch is applied durably, before the commit timestamp is published.
    AfterApply,
    /// In the middle of replaying a log at startup.
    DuringReplay,
    /// In the middle of a checkpoint/rotation.
    DuringCheckpoint,
    /// After a commit's record versions and its index-maintenance entries have been
    /// assembled in memory, but **before** any of them is persisted: a crash here
    /// must leave neither the record nor its index entries — they are atomic.
    DuringIndexUpdate,
    /// On the write path, after the source commit is durable but before the
    /// shard's projection-maintenance pass runs: a crash here must leave the source
    /// durable and the projection lagging (never corrupt), and the lag must
    /// converge once maintenance resumes.
    DuringProjectionMaintenance,
    /// In the middle of writing a backup archive: a crash here must leave a
    /// truncated archive that restore rejects, with the source directory intact.
    DuringBackup,
}

impl FaultPoint {
    /// The wire name matched against `REDUNT_FAULT_POINT`.
    pub fn name(self) -> &'static str {
        match self {
            FaultPoint::BeforeWalWrite => "BeforeWalWrite",
            FaultPoint::AfterWalBeginBeforeCommit => "AfterWalBeginBeforeCommit",
            FaultPoint::AfterWalSyncBeforeApply => "AfterWalSyncBeforeApply",
            FaultPoint::AfterApply => "AfterApply",
            FaultPoint::DuringReplay => "DuringReplay",
            FaultPoint::DuringCheckpoint => "DuringCheckpoint",
            FaultPoint::DuringIndexUpdate => "DuringIndexUpdate",
            FaultPoint::DuringProjectionMaintenance => "DuringProjectionMaintenance",
            FaultPoint::DuringBackup => "DuringBackup",
        }
    }

    /// Every defined fault point, in matrix order.
    pub const ALL: [FaultPoint; 9] = [
        FaultPoint::BeforeWalWrite,
        FaultPoint::AfterWalBeginBeforeCommit,
        FaultPoint::AfterWalSyncBeforeApply,
        FaultPoint::AfterApply,
        FaultPoint::DuringReplay,
        FaultPoint::DuringCheckpoint,
        FaultPoint::DuringIndexUpdate,
        FaultPoint::DuringProjectionMaintenance,
        FaultPoint::DuringBackup,
    ];
}

#[cfg(feature = "fault-inject")]
mod imp {
    use super::FaultPoint;
    use std::sync::OnceLock;

    fn configured() -> Option<FaultPoint> {
        static CONFIGURED: OnceLock<Option<FaultPoint>> = OnceLock::new();
        *CONFIGURED.get_or_init(|| {
            std::env::var("REDUNT_FAULT_POINT")
                .ok()
                .and_then(|name| FaultPoint::ALL.into_iter().find(|p| p.name() == name))
        })
    }

    /// Abort the process if `point` is the configured crash point.
    #[inline]
    pub fn fire(point: FaultPoint) {
        if configured() == Some(point) {
            eprintln!("[redunt fault-inject] aborting at {point:?}");
            std::process::abort();
        }
    }
}

#[cfg(not(feature = "fault-inject"))]
mod imp {
    use super::FaultPoint;

    /// No-op in builds without the `fault-inject` feature.
    #[inline]
    pub fn fire(_point: FaultPoint) {}
}

pub use imp::fire;
