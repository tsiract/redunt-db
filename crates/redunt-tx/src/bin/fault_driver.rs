//! Test-only crash-injection driver for the recovery harness (M3 Step 6).
//!
//! This binary exists solely so the integration tests in `tests/recovery.rs` can
//! terminate a *real child process* at a chosen point on the commit/recovery path
//! (see [`redunt_tx::FaultPoint`]) and then verify what a fresh process observes
//! after reopening the log. It is not part of the library API and is never used by
//! production code.
//!
//! Usage:
//!
//! ```text
//! fault_driver <memory|redb> <commit|recover|checkpoint> <dir> [value]
//! ```
//!
//! If the environment variable `REDUNT_FAULT_POINT` names a fault point and the
//! build has the `fault-inject` feature enabled, the process `abort()`s at that
//! point (SIGABRT). Otherwise it performs the command and exits 0.

use std::path::PathBuf;
use std::process::ExitCode;

use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_storage::{MemoryStore, RedbStore, StorageEngine};
use redunt_tx::TransactionManager;

/// A deterministic record identity derived from an integer, so the parent test
/// process can look up exactly the record a child wrote.
fn id_for(value: i64) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[8..].copy_from_slice(&(value as u64).to_be_bytes());
    RecordId::from_bytes(bytes)
}

fn fields(age: i64) -> Vec<(ColumnId, Value)> {
    vec![(ColumnId(3), Value::Int(age))]
}

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("fault_driver error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        return Err(
            "usage: fault_driver <memory|redb> <commit|recover|checkpoint> <dir> [value]".into(),
        );
    }
    let engine = args[1].as_str();
    let command = args[2].as_str();
    let dir = PathBuf::from(&args[3]);
    let value: i64 = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(1);
    let wal = dir.join("redunt.wal");

    match engine {
        "memory" => {
            let (manager, _report) = TransactionManager::open(MemoryStore::new(), &wal, 1)?;
            run(manager, command, value)
        }
        "redb" => {
            let store = RedbStore::create(dir.join("redunt.db"))?;
            let (manager, _report) = TransactionManager::open(store, &wal, 1)?;
            run(manager, command, value)
        }
        other => Err(format!("unknown engine {other}").into()),
    }
}

fn run<S: StorageEngine>(
    manager: TransactionManager<S>,
    command: &str,
    value: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        // Commit one record; a configured fault point may abort mid-commit.
        "commit" => {
            let mut tx = manager.begin();
            tx.insert_with_id(id_for(value), fields(value))?;
            let outcome = tx.commit()?;
            println!("committed id={} ts={}", id_for(value), outcome.commit_ts);
        }
        // Opening the manager already replayed the log; just report the horizon.
        "recover" => {
            println!("recovered visible_ts={}", manager.visible_ts());
        }
        // Commit then checkpoint (WAL rotation); a fault may abort either step.
        "checkpoint" => {
            let mut tx = manager.begin();
            tx.insert_with_id(id_for(value), fields(value))?;
            tx.commit()?;
            manager.checkpoint()?;
            println!("checkpointed at visible_ts={}", manager.visible_ts());
        }
        other => return Err(format!("unknown command {other}").into()),
    }
    Ok(())
}
