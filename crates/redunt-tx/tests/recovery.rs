//! Crash and recovery tests (M3 Step 6).
//!
//! A panic in an unwindable handler is **not** a crash: it leaves unwound
//! destructors, flushed userspace buffers and a live process. The only credible
//! way to demonstrate WAL recovery is to terminate a *real child process* on the
//! commit / replay / checkpoint path and then reopen the log in the parent. Each
//! test below spawns the `fault_driver` binary, which `abort()`s (SIGABRT) at a
//! configured [`redunt_tx::FaultPoint`], and asserts what a fresh process sees.
//!
//! Gated on `fault-inject` (enabled by `make check`'s `--all-features`) and on
//! POSIX signals; elsewhere the file compiles to nothing.
//!
//! ## What is and is not proven here
//!
//! These tests demonstrate **process-crash** recovery: after an abnormal
//! termination the log is replayable and committed transactions survive. They do
//! **not** prove **power-loss** durability — that requires storable/volatile
//! media simulation and a hardware-level `fsync` guarantee this environment
//! cannot provide. See `docs/plans/architecture/recovery.md` and the M3 report.

#![cfg(all(feature = "fault-inject", unix))]

use std::path::Path;
use std::process::{Command, Output};

use redunt_core::schema::ColumnId;
use redunt_core::{Record, RecordId, Value};
use redunt_storage::{MemoryStore, RedbStore};
use redunt_tx::{RecoveryReport, TransactionManager, TxError, FRAME_HEADER_LEN, WAL_HEADER_LEN};

/// Cargo-provided path to the just-built fault-injection child binary.
const DRIVER: &str = env!("CARGO_BIN_EXE_fault_driver");

/// The same deterministic identity the driver derives from its integer argument,
/// so the parent can look up exactly the record a (possibly crashed) child wrote.
fn id_for(value: i64) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[8..].copy_from_slice(&(value as u64).to_be_bytes());
    RecordId::from_bytes(bytes)
}

/// The single field layout the driver writes (`ColumnId(3) -> age`).
fn fields(age: i64) -> Vec<(ColumnId, Value)> {
    vec![(ColumnId(3), Value::Int(age))]
}

fn age_of(record: &Record) -> i64 {
    match record.field(ColumnId(3)) {
        Some(Value::Int(v)) => *v,
        other => panic!("expected an int age, got {other:?}"),
    }
}

/// Run the child driver; when `fault` is set the child aborts at that point.
fn run_child(engine: &str, command: &str, dir: &Path, value: i64, fault: Option<&str>) -> Output {
    let mut cmd = Command::new(DRIVER);
    cmd.arg(engine).arg(command).arg(dir).arg(value.to_string());
    match fault {
        Some(point) => {
            cmd.env("REDUNT_FAULT_POINT", point);
        }
        None => {
            cmd.env_remove("REDUNT_FAULT_POINT");
        }
    }
    cmd.output().expect("failed to spawn fault_driver")
}

/// Assert the child did not exit normally and that it reached `point` (its
/// `eprintln!` marker is on stderr, proving the abort came from fault injection
/// and not from an unrelated failure).
fn assert_aborted(output: &Output, point: &str) {
    assert!(
        !output.status.success(),
        "child at {point} should have been terminated, but exited {:?}",
        output.status.code()
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("aborting at"),
        "child did not report reaching {point}; stderr:\n{stderr}"
    );
}

fn open_redb(dir: &Path) -> (TransactionManager<RedbStore>, RecoveryReport) {
    let store = RedbStore::create(dir.join("redunt.db")).unwrap();
    TransactionManager::open(store, dir.join("redunt.wal"), 1).unwrap()
}

fn open_memory(dir: &Path) -> (TransactionManager<MemoryStore>, RecoveryReport) {
    TransactionManager::open(MemoryStore::new(), dir.join("redunt.wal"), 1).unwrap()
}

// --- termination at each commit-path boundary ---------------------------------

#[test]
fn crash_before_wal_write_leaves_nothing_committed() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("redb", "commit", dir.path(), 1, Some("BeforeWalWrite")),
        "BeforeWalWrite",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 0);
    assert_eq!(report.discarded_txs, 0, "no frame was even written");
    assert!(mgr.read(id_for(1)).unwrap().is_none());
}

#[test]
fn crash_after_begin_before_commit_discards_the_incomplete_transaction() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child(
            "redb",
            "commit",
            dir.path(),
            2,
            Some("AfterWalBeginBeforeCommit"),
        ),
        "AfterWalBeginBeforeCommit",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 0, "no commit marker ⇒ not committed");
    assert_eq!(report.discarded_txs, 1, "the begun transaction is dropped");
    assert!(mgr.read(id_for(2)).unwrap().is_none());
}

#[test]
fn crash_after_wal_sync_before_apply_is_completed_by_recovery() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child(
            "redb",
            "commit",
            dir.path(),
            3,
            Some("AfterWalSyncBeforeApply"),
        ),
        "AfterWalSyncBeforeApply",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 1, "the durable commit marker replays");
    let record = mgr
        .read(id_for(3))
        .unwrap()
        .expect("a durable commit must survive the crash");
    assert_eq!(age_of(&record), 3);
}

#[test]
fn crash_after_apply_keeps_the_committed_record() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("redb", "commit", dir.path(), 4, Some("AfterApply")),
        "AfterApply",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 1);
    assert_eq!(age_of(&mgr.read(id_for(4)).unwrap().unwrap()), 4);
}

// --- recovery-path and checkpoint-path termination ----------------------------

#[test]
fn crash_during_replay_leaves_the_log_intact_and_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child("redb", "commit", dir.path(), 6, None)
        .status
        .success());

    // A child that aborts in the middle of replaying the committed log.
    assert_aborted(
        &run_child("redb", "recover", dir.path(), 6, Some("DuringReplay")),
        "DuringReplay",
    );

    // Reopening in the parent replays the untouched log again.
    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 1);
    assert_eq!(age_of(&mgr.read(id_for(6)).unwrap().unwrap()), 6);
}

#[test]
fn crash_during_checkpoint_preserves_the_committed_record() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child(
            "redb",
            "checkpoint",
            dir.path(),
            7,
            Some("DuringCheckpoint"),
        ),
        "DuringCheckpoint",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 1);
    assert_eq!(age_of(&mgr.read(id_for(7)).unwrap().unwrap()), 7);
}

// --- durability, idempotence and repeatability --------------------------------

#[test]
fn recovery_is_repeatable_and_never_double_applies() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child("redb", "commit", dir.path(), 5, None)
        .status
        .success());

    for round in 0..3 {
        let (mgr, report) = open_redb(dir.path());
        assert_eq!(report.committed_txs, 1, "round {round}");
        assert_eq!(age_of(&mgr.read(id_for(5)).unwrap().unwrap()), 5);
        assert_eq!(
            mgr.version_count(id_for(5)).unwrap(),
            1,
            "replay must be idempotent (round {round})"
        );
    }
}

#[test]
fn all_committed_transactions_survive_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child("redb", "commit", dir.path(), 11, None)
        .status
        .success());
    assert!(run_child("redb", "commit", dir.path(), 12, None)
        .status
        .success());
    // A third commit crashes after durability but before it is applied locally.
    assert_aborted(
        &run_child(
            "redb",
            "commit",
            dir.path(),
            13,
            Some("AfterWalSyncBeforeApply"),
        ),
        "AfterWalSyncBeforeApply",
    );

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.committed_txs, 3);
    for v in [11, 12, 13] {
        assert_eq!(
            age_of(&mgr.read(id_for(v)).unwrap().unwrap()),
            v,
            "existing committed records stay readable"
        );
    }
}

#[test]
fn memory_engine_recovers_committed_records_from_the_wal_alone() {
    let dir = tempfile::tempdir().unwrap();
    // The in-memory engine is non-durable, so the WAL is the only surviving
    // artifact — recovery must reconstruct the committed state purely by replay.
    assert!(run_child("memory", "commit", dir.path(), 21, None)
        .status
        .success());

    let (mgr, report) = open_memory(dir.path());
    assert_eq!(report.committed_txs, 1);
    assert_eq!(age_of(&mgr.read(id_for(21)).unwrap().unwrap()), 21);
}

// --- corruption handling ------------------------------------------------------

#[test]
fn mid_log_corruption_is_reported_not_silently_truncated() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child("redb", "commit", dir.path(), 31, None)
        .status
        .success());
    assert!(run_child("redb", "commit", dir.path(), 32, None)
        .status
        .success());

    let wal = dir.path().join("redunt.wal");
    let mut bytes = std::fs::read(&wal).unwrap();
    // Flip a byte inside the *first* frame's payload. Intact frames follow, so
    // this is a genuine mid-log hole, not a crash-induced torn tail.
    let victim = WAL_HEADER_LEN + FRAME_HEADER_LEN;
    bytes[victim] ^= 0xff;
    std::fs::write(&wal, &bytes).unwrap();

    let store = RedbStore::create(dir.path().join("redunt.db")).unwrap();
    // `TransactionManager` is deliberately not `Debug`; map the success away so
    // the `Result<(), TxError>` can be formatted on failure.
    let result = TransactionManager::open(store, &wal, 1).map(|_| ());
    assert!(
        matches!(result, Err(TxError::WalCorrupt { .. })),
        "mid-log corruption must be a hard error, got {result:?}"
    );
}

#[test]
fn torn_tail_is_discarded_and_the_log_stays_usable() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child("redb", "commit", dir.path(), 41, None)
        .status
        .success());

    // Append a partial frame header (< FRAME_HEADER_LEN) to simulate a crash
    // mid-write of the next frame.
    let wal = dir.path().join("redunt.wal");
    let mut bytes = std::fs::read(&wal).unwrap();
    let committed_len = bytes.len();
    bytes.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    std::fs::write(&wal, &bytes).unwrap();

    let (mgr, report) = open_redb(dir.path());
    assert_eq!(report.truncated_bytes, 3, "the torn tail is discarded");
    assert_eq!(
        report.committed_txs, 1,
        "the committed record before the tear survives"
    );
    // §8 replay metrics: this log was never check-pointed, so redo begins at the
    // header and the committed frames are the replayed span.
    assert_eq!(
        report.checkpoint_lsn, WAL_HEADER_LEN as u64,
        "no checkpoint frame: redo begins at the log header"
    );
    assert!(
        report.frames_replayed > 0,
        "the committed transaction's frames were replayed"
    );
    assert!(
        report.wal_bytes_replayed > 0,
        "a non-empty WAL span was replayed"
    );
    assert_eq!(age_of(&mgr.read(id_for(41)).unwrap().unwrap()), 41);
    assert_eq!(
        std::fs::metadata(&wal).unwrap().len() as usize,
        committed_len,
        "the log is physically truncated to the last intact boundary"
    );

    // The log remains usable for new transactions after the tear.
    let mut tx = mgr.begin();
    tx.insert_with_id(id_for(42), fields(42)).unwrap();
    tx.commit().unwrap();
    assert_eq!(age_of(&mgr.read(id_for(42)).unwrap().unwrap()), 42);
}
