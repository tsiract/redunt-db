//! Crash-injection points for the fault-injection harness (`PLAN.md` §11 Exp.3;
//! §20.6; `recovery.md` §12).
//!
//! A real process crash — not a panicking handler — is the only credible way to
//! demonstrate recovery, so the durability- and derivation-relevant paths expose
//! a set of points at which a test can terminate the process with `abort()`
//! (SIGABRT). They live in `redunt-core` so that every such path names the same
//! set: the commit path (`redunt-tx`), the projection-maintenance path (driven by
//! `redunt-server`), the operational backup path (`redunt-ops`), and the durable
//! consensus path (`redunt-replica`, P2.1.7).
//!
//! The points are inert unless the process was started with the `REDUNT_FAULT_POINT`
//! environment variable naming one of them, and the aborting behaviour is
//! compiled only under the `fault-inject` feature (enabled by `--all-features` in
//! `make check`, **off** in any production build). When the feature is disabled
//! [`fire`] is an inlined no-op, so it costs nothing on the real paths.
//!
//! A test can also arm a point **programmatically** with [`arm`] (and clear it
//! with [`disarm`]). This lets a child process run its setup normally and then arm
//! a point immediately before the operation under test — the only way to fire a
//! boundary (e.g. "before client acknowledgement") that would otherwise be
//! reached during startup. An armed point takes precedence over the environment
//! variable.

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
    /// On the durable consensus path, before the first byte of a Raft log append
    /// is written: the append must be absent after recovery.
    BeforeLogAppend,
    /// After a Raft log append's bytes have reached the file but before the
    /// `fsync` returns. Under a **process** crash the page cache survives, so the
    /// frame is still recovered; this point is the pre-`fsync` boundary, not a
    /// power-loss claim.
    DuringLogAppend,
    /// After a Raft log append (and its `fsync`) is durable, before the hard state
    /// is written — i.e. the entry is on the leader's disk but **not yet shipped**.
    AfterLogAppend,
    /// After the local append and hard state are durable, just before the leader
    /// ships `AppendEntries` — the "before replication" boundary.
    BeforeReplicate,
    /// After the Raft hard state (`term`/`vote`/`commit`) is flushed: the
    /// durability boundary for a vote and for an advanced commit index.
    AfterHardStatePersist,
    /// Before a committed entry is handed to the replicated state machine — the
    /// point after committing and before applying.
    BeforeApplyEntry,
    /// After a replica applies a batch of committed entries and persists its
    /// applied watermark, before the shared applied state is updated.
    AfterApplyEntry,
    /// On the leader, after a quorum durably acknowledged a proposal and it was
    /// applied, but **before** the proposal is reported committed to the client.
    BeforeClientAck,
    /// Before a snapshot is written to disk (during log compaction or the
    /// installation of a leader-shipped snapshot).
    BeforeSnapshotPersist,
    /// After a compaction snapshot is written, before the log is rewritten to drop
    /// the compacted prefix (§3.6 ordering: snapshot → log → state).
    AfterSnapshotPersist,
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
            FaultPoint::BeforeLogAppend => "BeforeLogAppend",
            FaultPoint::DuringLogAppend => "DuringLogAppend",
            FaultPoint::AfterLogAppend => "AfterLogAppend",
            FaultPoint::BeforeReplicate => "BeforeReplicate",
            FaultPoint::AfterHardStatePersist => "AfterHardStatePersist",
            FaultPoint::BeforeApplyEntry => "BeforeApplyEntry",
            FaultPoint::AfterApplyEntry => "AfterApplyEntry",
            FaultPoint::BeforeClientAck => "BeforeClientAck",
            FaultPoint::BeforeSnapshotPersist => "BeforeSnapshotPersist",
            FaultPoint::AfterSnapshotPersist => "AfterSnapshotPersist",
        }
    }

    /// Every defined fault point, in matrix order.
    pub const ALL: [FaultPoint; 19] = [
        FaultPoint::BeforeWalWrite,
        FaultPoint::AfterWalBeginBeforeCommit,
        FaultPoint::AfterWalSyncBeforeApply,
        FaultPoint::AfterApply,
        FaultPoint::DuringReplay,
        FaultPoint::DuringCheckpoint,
        FaultPoint::DuringIndexUpdate,
        FaultPoint::DuringProjectionMaintenance,
        FaultPoint::DuringBackup,
        FaultPoint::BeforeLogAppend,
        FaultPoint::DuringLogAppend,
        FaultPoint::AfterLogAppend,
        FaultPoint::BeforeReplicate,
        FaultPoint::AfterHardStatePersist,
        FaultPoint::BeforeApplyEntry,
        FaultPoint::AfterApplyEntry,
        FaultPoint::BeforeClientAck,
        FaultPoint::BeforeSnapshotPersist,
        FaultPoint::AfterSnapshotPersist,
    ];
}

#[cfg(feature = "fault-inject")]
mod imp {
    use super::FaultPoint;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::OnceLock;

    /// The programmatically-armed point, as its index in [`FaultPoint::ALL`] plus
    /// one; `0` means "nothing armed" (fall back to the environment variable).
    static ARMED: AtomicU8 = AtomicU8::new(0);

    fn index_of(point: FaultPoint) -> u8 {
        FaultPoint::ALL
            .iter()
            .position(|p| *p == point)
            .expect("every fault point must be listed in FaultPoint::ALL") as u8
            + 1
    }

    fn configured() -> Option<FaultPoint> {
        static CONFIGURED: OnceLock<Option<FaultPoint>> = OnceLock::new();
        *CONFIGURED.get_or_init(|| {
            std::env::var("REDUNT_FAULT_POINT")
                .ok()
                .and_then(|name| FaultPoint::ALL.into_iter().find(|p| p.name() == name))
        })
    }

    /// Abort the process if `point` is the armed/configured crash point.
    #[inline]
    pub fn fire(point: FaultPoint) {
        let armed = ARMED.load(Ordering::Relaxed);
        if armed != 0 {
            if armed == index_of(point) {
                abort(point);
            }
            return;
        }
        if configured() == Some(point) {
            abort(point);
        }
    }

    #[cold]
    fn abort(point: FaultPoint) -> ! {
        eprintln!("[redunt fault-inject] aborting at {point:?}");
        std::process::abort();
    }

    /// Arm `point` so the next [`fire`] for it aborts, overriding the
    /// `REDUNT_FAULT_POINT` environment variable.
    pub fn arm(point: FaultPoint) {
        ARMED.store(index_of(point), Ordering::SeqCst);
    }

    /// Clear any armed point, restoring environment-variable behaviour.
    pub fn disarm() {
        ARMED.store(0, Ordering::SeqCst);
    }
}

#[cfg(not(feature = "fault-inject"))]
mod imp {
    use super::FaultPoint;

    /// No-op in builds without the `fault-inject` feature.
    #[inline]
    pub fn fire(_point: FaultPoint) {}

    /// No-op in builds without the `fault-inject` feature.
    #[inline]
    pub fn arm(_point: FaultPoint) {}

    /// No-op in builds without the `fault-inject` feature.
    #[inline]
    pub fn disarm() {}
}

pub use imp::{arm, disarm, fire};
