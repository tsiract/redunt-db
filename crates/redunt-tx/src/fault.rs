//! Crash-injection points for the recovery test harness (`PLAN.md` §11 Exp.3;
//! `recovery.md` §12).
//!
//! A real process crash — not a panicking handler — is the only credible way to
//! demonstrate WAL recovery, so the commit path exposes a handful of points at
//! which a test can terminate the process with `abort()` (SIGABRT). The points
//! are inert unless the process was started with the `REDUNT_FAULT_POINT`
//! environment variable naming one of them, and the aborting behaviour is
//! compiled only under the `fault-inject` feature (enabled by `--all-features` in
//! `make check`, **off** in any production build). When the feature is disabled
//! [`fire`] is an inlined no-op, so it costs nothing on the real commit path.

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
        }
    }
}

#[cfg(feature = "fault-inject")]
mod imp {
    use super::FaultPoint;
    use std::sync::OnceLock;

    fn configured() -> Option<FaultPoint> {
        static CONFIGURED: OnceLock<Option<FaultPoint>> = OnceLock::new();
        *CONFIGURED.get_or_init(|| {
            const ALL: [FaultPoint; 6] = [
                FaultPoint::BeforeWalWrite,
                FaultPoint::AfterWalBeginBeforeCommit,
                FaultPoint::AfterWalSyncBeforeApply,
                FaultPoint::AfterApply,
                FaultPoint::DuringReplay,
                FaultPoint::DuringCheckpoint,
            ];
            std::env::var("REDUNT_FAULT_POINT")
                .ok()
                .and_then(|name| ALL.into_iter().find(|p| p.name() == name))
        })
    }

    /// Abort the process if `point` is the configured crash point.
    #[inline]
    pub fn fire(point: FaultPoint) {
        if configured() == Some(point) {
            eprintln!("[redunt-tx fault-inject] aborting at {point:?}");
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
