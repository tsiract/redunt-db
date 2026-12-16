//! ReduntDB Phase 0 development harness (the process behind `make dev`).
//!
//! This is **not** a database server. There is no wire protocol, no query engine,
//! no transactions, and no replication. It exists so the `make dev` / `make kill`
//! lifecycle operates on a real, long-lived process instead of a no-op: on startup
//! it wires the Experiment 1 record store over the redb substrate together with an
//! Experiment 2 ordered index, proves the two cooperate, reports status, and then
//! idles until it is terminated.
//!
//! Explicit limitations (PLAN.md §16, "no fake implementations"):
//!
//! - No network listener is bound. `DEV_PORT` is read and reported but unused.
//! - Only the M1 storage and M2 indexing prototypes are wired; later milestones
//!   (transactions, projections, partitioning, replication) are not present.

use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_index::{encode_value, ordered_lookup, Index, OrderedIndex};
use redunt_storage::{RecordStore, RedbStore, StorageEngine, WriteBatch};

/// Column id used for the demo `age` field (see `redunt-core` schema docs).
const AGE: ColumnId = ColumnId(4);
/// Index id for the demo ordered index over `age`.
const AGE_INDEX: u64 = 1;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[redunt-server] fatal: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::var("DEV_PORT").unwrap_or_else(|_| "7878".to_string());
    let dir = std::env::var("DEV_DIR").unwrap_or_else(|_| ".redunt-dev".to_string());
    std::fs::create_dir_all(&dir)?;

    let path = Path::new(&dir).join("redunt.redb");
    let store = RecordStore::new(RedbStore::create(&path)?, 1);

    // Prove the M1 record store and M2 ordered index work together.
    let ids = store.insert_batch(vec![
        vec![(AGE, Value::Int(30))],
        vec![(AGE, Value::Int(41))],
        vec![(AGE, Value::Int(25))],
    ])?;

    let index = OrderedIndex::new(AGE_INDEX);
    let mut batch = WriteBatch::new();
    for id in &ids {
        if let Some(record) = store.get(*id)? {
            if let Some(value) = record.field(AGE) {
                index.put(&mut batch, &encode_value(value)?, id);
            }
        }
    }
    store.engine().commit(batch)?;

    let probe = encode_value(&Value::Int(41))?;
    let hits = ordered_lookup(store.engine(), &index, &probe)?;
    let stats = store.stats()?;

    println!(
        "[redunt-server] Phase 0 dev harness ready (pid {}).",
        std::process::id()
    );
    println!(
        "[redunt-server] data dir: {dir}  substrate: {}",
        store.engine().backend()
    );
    println!(
        "[redunt-server] wired M1 record storage + M2 ordered index: {} records; \
         age=41 -> {} index hit(s); entries={:?}; bytes={:?}",
        ids.len(),
        hits.len(),
        stats.entries,
        stats.bytes
    );
    println!(
        "[redunt-server] DEV_PORT={port} recorded but NOT bound: no wire protocol is implemented yet."
    );
    println!("[redunt-server] idling until killed (`make kill`).");

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
