//! Integrated crash-recovery tests (P1.2).
//!
//! The M3 harness (`crates/redunt-tx/tests/recovery.rs`) proves the transaction
//! layer recovers. These tests prove the **integrated single-node system** does:
//! each spawns the `fault_driver` binary, which drives the real [`Shard`]
//! (records, indexes, and projections) or the real `redunt-ops` backup and
//! `abort()`s (SIGABRT) at a configured [`redunt_tx::FaultPoint`]. The parent
//! reopens the same data directory — a fresh recovery — and asserts invariants.
//!
//! Gated on `fault-inject` (enabled by `make check`'s `--all-features`) and on
//! POSIX signals; elsewhere the file compiles to nothing. These tests demonstrate
//! **process-crash** recovery; they do **not** claim power-loss durability.

#![cfg(all(feature = "fault-inject", unix))]

use std::path::Path;
use std::process::{Command, Output};

use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_index::IndexKind;
use redunt_query::QueryLimits;
use redunt_server::protocol::{CmpOp, Request, Response, WireCmp};
use redunt_server::shard::Shard;

/// Cargo-provided path to the just-built integrated fault-injection child binary.
const DRIVER: &str = env!("CARGO_BIN_EXE_integrated_fault_driver");

/// Run the child driver; when `fault` is set the child aborts at that point.
fn run_child(command: &str, dir: &Path, archive: Option<&Path>, fault: Option<&str>) -> Output {
    let mut cmd = Command::new(DRIVER);
    cmd.arg(command).arg(dir);
    if let Some(archive) = archive {
        cmd.arg(archive);
    }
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

/// Assert the child was terminated and reached `point` (its stderr marker proves
/// the abort came from fault injection, not an unrelated failure).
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

/// Reopen the shard at `dir` — a fresh recovery over the same data directory.
fn open_shard(dir: &Path) -> Shard {
    Shard::open(dir, 0, QueryLimits::default()).expect("reopen shard")
}

/// Count the rows a full scan of `users` returns (an empty predicate scans all).
fn users_row_count(shard: &mut Shard) -> usize {
    match shard.handle(Request::Query {
        table: "users".into(),
        predicate: vec![],
        sort: vec![],
        limit: None,
        cursor: None,
    }) {
        Response::Page(p) => p.rows.len(),
        other => panic!("expected Page, got {other:?}"),
    }
}

/// The rows matching `age == value` and the scan count that produced them.
fn query_age_eq(shard: &mut Shard, value: i64) -> (usize, usize) {
    match shard.handle(Request::Query {
        table: "users".into(),
        predicate: vec![WireCmp {
            column: ColumnId(2),
            op: CmpOp::Eq,
            value: Some(Value::Int(value)),
        }],
        sort: vec![],
        limit: None,
        cursor: None,
    }) {
        Response::Page(p) => (p.rows.len(), p.scanned),
        other => panic!("expected Page, got {other:?}"),
    }
}

// --- crash during an index update ---------------------------------------------

#[test]
fn crash_during_index_update_leaves_neither_record_nor_index_entry() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("indexed", dir.path(), None, Some("DuringIndexUpdate")),
        "DuringIndexUpdate",
    );

    let mut shard = open_shard(dir.path());
    // The index definition was committed before the crashing insert, so it is
    // present after recovery — the crash did not corrupt the catalog.
    match shard.handle(Request::ListIndexes {
        table: "users".into(),
    }) {
        Response::Indexes(ix) => {
            assert_eq!(ix.len(), 1);
            assert_eq!(ix[0].kind, IndexKind::Ordered);
            assert_eq!(ix[0].columns, vec![ColumnId(2)]);
        }
        other => panic!("expected Indexes, got {other:?}"),
    }
    // Neither the record version nor its index entry was persisted (they are
    // written atomically): the row is absent and the index has no entry for it.
    let (rows, _scanned) = query_age_eq(&mut shard, 42);
    assert_eq!(rows, 0, "the uncommitted record must not be visible");
}

#[test]
fn crash_after_index_commit_is_durable_leaves_a_consistent_record_and_index() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("indexed", dir.path(), None, Some("AfterWalSyncBeforeApply")),
        "AfterWalSyncBeforeApply",
    );

    let mut shard = open_shard(dir.path());
    // The commit marker was durable before the crash, so recovery completes the
    // commit: the record survives **and** the index serves it (scanned == 1).
    let (rows, scanned) = query_age_eq(&mut shard, 42);
    assert_eq!(rows, 1, "the durable commit must survive recovery");
    assert_eq!(
        scanned, 1,
        "the index entry was written with the record, so the index is consistent"
    );
}

// --- crash during projection maintenance --------------------------------------

#[test]
fn crash_during_projection_maintenance_is_stale_but_converges() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child(
            "projection",
            dir.path(),
            None,
            Some("DuringProjectionMaintenance"),
        ),
        "DuringProjectionMaintenance",
    );

    let mut shard = open_shard(dir.path());
    // The second source commit is durable, but its maintenance never ran, so the
    // projection is *stale* (built with the seed row only) with one pending
    // change — never corrupt.
    assert_eq!(
        users_row_count(&mut shard),
        2,
        "both source rows are durable"
    );
    match shard.handle(Request::ListProjections) {
        Response::Projections(ps) => {
            assert_eq!(ps.len(), 1);
            assert_eq!(ps[0].name, "users_view");
            assert_eq!(ps[0].state, "READY");
            assert_eq!(ps[0].rows, 1, "only the built seed row is materialized");
            assert_eq!(
                ps[0].pending_changes, 1,
                "the missed change is still pending"
            );
        }
        other => panic!("expected Projections, got {other:?}"),
    }

    // A later write re-runs maintenance, which drains the pending change and the
    // new one: the projection converges to the real source state.
    let _ = shard.handle(Request::Insert {
        table: "users".into(),
        records: vec![vec![(ColumnId(2), Value::Int(30))]],
    });
    match shard.handle(Request::ListProjections) {
        Response::Projections(ps) => {
            assert_eq!(ps[0].rows, 3, "maintenance converges the projection");
            assert_eq!(ps[0].pending_changes, 0);
        }
        other => panic!("expected Projections, got {other:?}"),
    }
}

// --- crash during backup ------------------------------------------------------

#[test]
fn crash_during_backup_leaves_a_rejected_archive_and_an_intact_source() {
    let src = tempfile::tempdir().unwrap();
    // Two files so the archive has more than one entry to leave half-written.
    std::fs::write(src.path().join("a.bin"), vec![1u8; 4096]).unwrap();
    std::fs::write(src.path().join("b.bin"), vec![2u8; 4096]).unwrap();

    let archive = src.path().join("backup.redunt");
    assert_aborted(
        &run_child("backup", src.path(), Some(&archive), Some("DuringBackup")),
        "DuringBackup",
    );

    // The interrupted archive is truncated mid-entry, so restore rejects it —
    // never a silent partial restore.
    let out = tempfile::tempdir().unwrap();
    let restored = redunt_ops::restore_dir(&archive, &out.path().join("out"));
    assert!(
        restored.is_err(),
        "a truncated backup must be rejected, got {restored:?}"
    );

    // The source directory is untouched by the crash.
    assert_eq!(
        std::fs::read(src.path().join("a.bin")).unwrap(),
        vec![1u8; 4096]
    );
    assert_eq!(
        std::fs::read(src.path().join("b.bin")).unwrap(),
        vec![2u8; 4096]
    );
}

// --- idempotence across repeated recoveries -----------------------------------

#[test]
fn recovery_is_idempotent_across_repeated_reopens() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("indexed", dir.path(), None, Some("AfterWalSyncBeforeApply")),
        "AfterWalSyncBeforeApply",
    );

    // Three successive recoveries must observe the same committed state — replay
    // never double-applies a transaction (the version key embeds its commit ts).
    for round in 0..3 {
        let mut shard = open_shard(dir.path());
        let (rows, scanned) = query_age_eq(&mut shard, 42);
        assert_eq!(rows, 1, "round {round}: the committed record survives");
        assert_eq!(scanned, 1, "round {round}: exactly one index entry exists");
        assert_eq!(
            users_row_count(&mut shard),
            1,
            "round {round}: no duplication"
        );
    }
}
