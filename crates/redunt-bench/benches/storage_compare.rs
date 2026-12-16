//! Storage comparison harness (ADR-001, `PLAN.md` §12.3, Phase 0.2 §2–§3).
//!
//! This is the **dedicated percentile pass**. Criterion reports a confidence
//! interval around the *mean* only, so — unlike the Criterion benches — this file
//! keeps every raw per-operation latency and reports `p50`/`p95`/`p99`/`max`
//! (`redunt_bench::stats`). It also measures:
//!
//! - **per-record insert latency** (one durable commit per record) *and*
//!   **batch-insert throughput** (one durable commit for the whole set);
//! - **point get, update, delete, and full range scan**;
//! - **recovery** (time to reopen a persisted store and serve the first read);
//! - **setup / execution / teardown** costs separately, so open and drop costs do
//!   not contaminate the operation latency.
//!
//! Engines compared: **redb** (the ADR-001 baseline), **Fjall**, **SQLite**, and
//! the in-memory substrate (a non-durable lower bound). RocksDB is *not* run here:
//! `environment.md` §3 records the host as a ~2.2 GiB-free guest, too small for a
//! RocksDB build + datasets; it stays a documented gap rather than a fabricated row.
//!
//! ## Durability equivalence (`methodology.md` §5)
//!
//! Every durable engine commits **durably once per logical write**:
//!
//! | Engine | Durability knob |
//! |--------|-----------------|
//! | redb   | `WriteTransaction::commit` fsyncs (default) |
//! | Fjall  | `batch.durability(Some(PersistMode::SyncAll))` (fdatasync) |
//! | SQLite | `journal_mode=DELETE`, `synchronous=FULL` (fsync journal+db per commit) |
//! | memory | none — reported as an explicitly non-equivalent lower bound |
//!
//! All engines store the **same bytes**: keys are ReduntDB `record_version_key`s
//! and values are `Record::encode` v1 blobs, so the workload is byte-identical.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use redunt_bench::gen_records;
use redunt_bench::stats::{time_ns, Latency};
use redunt_storage::keyspace::record_version_key;
use redunt_storage::{RangeSpec, RedbStore, StorageEngine, WriteBatch};

/// Logical table id stamped into every record key.
const TABLE_ID: u64 = 1;
/// Seeds the deterministic dataset (`redunt_bench::gen_records`).
const SEED: u64 = 0x1234;
/// Inline record cap (matches the record-format prototype limit).
const MAX_RECORD: usize = 1 << 20;

/// One reported `(engine × workload)` measurement.
struct Row {
    engine: &'static str,
    durability: &'static str,
    workload: &'static str,
    setup_us: f64,
    exec: Option<Latency>,
    ops_per_s: f64,
    teardown_us: f64,
    notes: String,
}

/// An ordered list of `(key, value)` pairs (scan results and batch inputs).
type Kvs = Vec<(Vec<u8>, Vec<u8>)>;

/// Build `n` `(key, value)` pairs from the deterministic record set.
fn dataset(n: usize) -> Kvs {
    gen_records(n, SEED)
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let key = record_version_key(TABLE_ID, &r.id, 1_000 + i as u64);
            let value = r.encode(MAX_RECORD).expect("record fits inline limit");
            (key, value)
        })
        .collect()
}

/// The minimal capability set every compared substrate must expose.
///
/// Method receivers are `&self` because all four backends support interior
/// mutability at the boundary (redb/Fjall take `&self`; SQLite autocommits;
/// memory uses a `RefCell`), which keeps the driver generic.
trait Engine: Sized {
    /// Report name.
    const NAME: &'static str;
    /// Durability semantics, verbatim for the report.
    const DURABILITY: &'static str;
    /// Whether `open(dir)` restores previously written data (drives the recovery row).
    const PERSISTENT: bool;

    /// Open (creating if needed) the store rooted at `dir`.
    fn open(dir: &Path) -> Result<Self, String>;
    /// Durable single-key put.
    fn put(&self, key: &[u8], value: &[u8]) -> Result<(), String>;
    /// Durable atomic batch put.
    fn batch_put(&self, kvs: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String>;
    /// Point read.
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String>;
    /// Durable delete.
    fn delete(&self, key: &[u8]) -> Result<(), String>;
    /// Forward scan of up to `limit` entries starting at (or after) `start`.
    fn scan_from(&self, start: &[u8], limit: usize) -> Result<Kvs, String>;
    /// Flush any buffered writes to the device.
    fn flush(&self) -> Result<(), String>;
}

// --- in-memory (non-durable lower bound) -----------------------------------

struct Memory {
    map: RefCell<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Engine for Memory {
    const NAME: &'static str = "memory";
    const DURABILITY: &'static str = "none (in-process; lower bound)";
    const PERSISTENT: bool = false;

    fn open(_dir: &Path) -> Result<Self, String> {
        Ok(Memory {
            map: RefCell::new(BTreeMap::new()),
        })
    }
    fn put(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        self.map.borrow_mut().insert(key.to_vec(), value.to_vec());
        Ok(())
    }
    fn batch_put(&self, kvs: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        let mut map = self.map.borrow_mut();
        for (k, v) in kvs {
            map.insert(k.clone(), v.clone());
        }
        Ok(())
    }
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(self.map.borrow().get(key).cloned())
    }
    fn delete(&self, key: &[u8]) -> Result<(), String> {
        self.map.borrow_mut().remove(key);
        Ok(())
    }
    fn scan_from(&self, start: &[u8], limit: usize) -> Result<Kvs, String> {
        let map = self.map.borrow();
        Ok(map
            .range(start.to_vec()..)
            .take(limit)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }
    fn flush(&self) -> Result<(), String> {
        Ok(())
    }
}

// --- redb (baseline) -------------------------------------------------------

struct Redb {
    store: RedbStore,
}

impl Engine for Redb {
    const NAME: &'static str = "redb";
    const DURABILITY: &'static str = "fsync per commit";
    const PERSISTENT: bool = true;

    fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("redunt.redb");
        let store = RedbStore::create(&path).map_err(|e| e.to_string())?;
        Ok(Redb { store })
    }
    fn put(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        let mut batch = WriteBatch::new();
        batch.put(key.to_vec(), value.to_vec());
        self.commit(batch)
    }
    fn batch_put(&self, kvs: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        let mut batch = WriteBatch::new();
        for (k, v) in kvs {
            batch.put(k.clone(), v.clone());
        }
        self.commit(batch)
    }
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.store.get(key).map_err(|e| e.to_string())
    }
    fn delete(&self, key: &[u8]) -> Result<(), String> {
        let mut batch = WriteBatch::new();
        batch.delete(key.to_vec());
        self.commit(batch)
    }
    fn scan_from(&self, start: &[u8], limit: usize) -> Result<Kvs, String> {
        let spec = RangeSpec::from(start.to_vec(), limit);
        self.store.scan(&spec).map_err(|e| e.to_string())
    }
    fn flush(&self) -> Result<(), String> {
        self.store.flush().map_err(|e| e.to_string())
    }
}

impl Redb {
    fn commit(&self, batch: WriteBatch) -> Result<(), String> {
        self.store
            .commit(batch)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

// --- Fjall (LSM) -----------------------------------------------------------

struct Fjall {
    keyspace: fjall::Keyspace,
    partition: fjall::Partition,
    _dir: PathBuf,
}

impl Engine for Fjall {
    const NAME: &'static str = "fjall";
    const DURABILITY: &'static str = "fdatasync per commit (SyncAll)";
    const PERSISTENT: bool = true;

    fn open(dir: &Path) -> Result<Self, String> {
        let folder = dir.join("fjall");
        let keyspace = fjall::Config::new(&folder)
            .open()
            .map_err(|e| format!("fjall open: {e}"))?;
        let partition = keyspace
            .open_partition("redunt", fjall::PartitionCreateOptions::default())
            .map_err(|e| format!("fjall partition: {e}"))?;
        Ok(Fjall {
            keyspace,
            partition,
            _dir: folder,
        })
    }
    fn put(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        self.partition
            .insert(key, value)
            .map_err(|e| format!("fjall insert: {e}"))?;
        self.keyspace
            .persist(fjall::PersistMode::SyncAll)
            .map_err(|e| format!("fjall persist: {e}"))
    }
    fn batch_put(&self, kvs: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        let mut batch = self.keyspace.batch();
        for (k, v) in kvs {
            batch.insert(&self.partition, k.as_slice(), v.as_slice());
        }
        batch
            .durability(Some(fjall::PersistMode::SyncAll))
            .commit()
            .map_err(|e| format!("fjall batch commit: {e}"))
    }
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.partition
            .get(key)
            .map(|opt| opt.map(|v| v.as_ref().to_vec()))
            .map_err(|e| format!("fjall get: {e}"))
    }
    fn delete(&self, key: &[u8]) -> Result<(), String> {
        self.partition
            .remove(key)
            .map_err(|e| format!("fjall remove: {e}"))?;
        self.keyspace
            .persist(fjall::PersistMode::SyncAll)
            .map_err(|e| format!("fjall persist: {e}"))
    }
    fn scan_from(&self, start: &[u8], limit: usize) -> Result<Kvs, String> {
        let mut out = Vec::new();
        for item in self.partition.range(start.to_vec()..) {
            if out.len() >= limit {
                break;
            }
            let (k, v) = item.map_err(|e| format!("fjall range: {e}"))?;
            out.push((k.as_ref().to_vec(), v.as_ref().to_vec()));
        }
        Ok(out)
    }
    fn flush(&self) -> Result<(), String> {
        self.keyspace
            .persist(fjall::PersistMode::SyncAll)
            .map_err(|e| format!("fjall persist: {e}"))
    }
}

// --- SQLite ----------------------------------------------------------------

struct Sqlite {
    conn: rusqlite::Connection,
}

impl Engine for Sqlite {
    const NAME: &'static str = "sqlite";
    const DURABILITY: &'static str = "fsync per commit (synchronous=FULL)";
    const PERSISTENT: bool = true;

    fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("redunt.sqlite");
        let conn = rusqlite::Connection::open(&path).map_err(|e| format!("sqlite open: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=DELETE;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS kv (k BLOB PRIMARY KEY, v BLOB) WITHOUT ROWID;",
        )
        .map_err(|e| format!("sqlite pragma/schema: {e}"))?;
        Ok(Sqlite { conn })
    }
    fn put(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO kv (k, v) VALUES (?1, ?2)",
                rusqlite::params![key, value],
            )
            .map(|_| ())
            .map_err(|e| format!("sqlite insert: {e}"))
    }
    fn batch_put(&self, kvs: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        // One explicit transaction ⇒ one durable commit for the whole batch.
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("sqlite begin: {e}"))?;
        {
            let mut stmt = tx
                .prepare("INSERT OR REPLACE INTO kv (k, v) VALUES (?1, ?2)")
                .map_err(|e| format!("sqlite prepare: {e}"))?;
            for (k, v) in kvs {
                stmt.execute(rusqlite::params![k, v])
                    .map_err(|e| format!("sqlite batch insert: {e}"))?;
            }
        }
        tx.commit().map_err(|e| format!("sqlite commit: {e}"))
    }
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT v FROM kv WHERE k = ?1",
                rusqlite::params![key],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(|e| format!("sqlite get: {e}"))
    }
    fn delete(&self, key: &[u8]) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM kv WHERE k = ?1", rusqlite::params![key])
            .map(|_| ())
            .map_err(|e| format!("sqlite delete: {e}"))
    }
    fn scan_from(&self, start: &[u8], limit: usize) -> Result<Kvs, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT k, v FROM kv WHERE k >= ?1 ORDER BY k LIMIT ?2")
            .map_err(|e| format!("sqlite prepare scan: {e}"))?;
        let rows = stmt
            .query_map(rusqlite::params![start, limit as i64], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|e| format!("sqlite scan: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("sqlite scan row: {e}"))?);
        }
        Ok(out)
    }
    fn flush(&self) -> Result<(), String> {
        // synchronous=FULL commits are durable; nothing to flush explicitly.
        Ok(())
    }
}

// --- driver ----------------------------------------------------------------

/// Throughput in ops/s for a sample set of `n` operations.
fn ops_per_s(n: usize, exec: &Latency) -> f64 {
    let seconds = exec.total_ns() / 1e9;
    if seconds > 0.0 {
        n as f64 / seconds
    } else {
        f64::INFINITY
    }
}

/// Build a row from a per-operation sample set.
#[allow(clippy::too_many_arguments)] // a flat row packer; a params struct adds noise here
fn sample_row(
    workload: &'static str,
    durability: &'static str,
    engine: &'static str,
    n: usize,
    setup_us: f64,
    samples: Vec<u64>,
    teardown_us: f64,
    notes: String,
) -> Row {
    let exec = Latency::from_nanos(samples);
    let throughput = ops_per_s(n, &exec);
    Row {
        engine,
        durability,
        workload,
        setup_us,
        exec: Some(exec),
        ops_per_s: throughput,
        teardown_us,
        notes,
    }
}

/// Run the full workload suite for one engine, appending rows.
///
/// Group 1 uses a single live store: single inserts seed it, then the read
/// workloads run against the same seeded store, then it is torn down. Recovery is
/// measured by reopening `g1`. Group 2 uses a fresh store for the
/// mutating workloads (batch insert, update, delete).
fn run_engine<E: Engine>(
    root: &Path,
    data: &[(Vec<u8>, Vec<u8>)],
    scan_reps: usize,
    rows: &mut Vec<Row>,
) {
    let n = data.len();
    let engine_dir = root.join(E::NAME);
    let _ = std::fs::remove_dir_all(&engine_dir);
    let g1 = engine_dir.join("g1");
    let g2 = engine_dir.join("g2");
    std::fs::create_dir_all(&g1).expect("create g1");
    std::fs::create_dir_all(&g2).expect("create g2");

    // ================= Group 1: insert_single / point_get / range_scan ======
    let (store, open_ns) = time_ns(|| E::open(&g1).expect("open g1"));
    let setup_us = open_ns as f64 / 1000.0;

    // --- per-record insert latency (one durable commit per record) ---
    let mut insert_samples = Vec::with_capacity(n);
    for (k, v) in data {
        let (res, ns) = time_ns(|| store.put(k, v));
        res.expect("insert");
        insert_samples.push(ns);
    }

    // --- point get over the seeded store (same live instance) ---
    let mut get_samples = Vec::with_capacity(n);
    for (k, _) in data {
        let (res, ns) = time_ns(|| store.get(k));
        let v = res.expect("get");
        assert!(v.is_some(), "seeded key must be present for point_get");
        get_samples.push(ns);
    }
    // --- range scan: forward scan of the whole keyspace, a few reps ---
    // Start at the smallest seeded key so the scan returns every entry (keys sort
    // by their UUIDv7 id, not by insertion order).
    let start = data
        .iter()
        .map(|(k, _)| k)
        .min()
        .expect("non-empty dataset")
        .clone();
    let mut scan_samples = Vec::with_capacity(scan_reps);
    for _ in 0..scan_reps {
        let (res, ns) = time_ns(|| store.scan_from(&start, n));
        let got = res.expect("scan");
        assert_eq!(got.len(), n, "range scan must return every seeded entry");
        scan_samples.push(ns);
    }
    // teardown = flush + drop of the seeded store
    let ((), flush_ns) = time_ns(|| store.flush().expect("flush"));
    let ((), drop_ns) = time_ns(|| drop(store));
    let teardown_us = (flush_ns + drop_ns) as f64 / 1000.0;

    rows.push(sample_row(
        "insert_single",
        E::DURABILITY,
        E::NAME,
        n,
        setup_us,
        insert_samples,
        teardown_us,
        format!("{n} durable single-key commits (per-record latency); setup/teardown owned here"),
    ));
    rows.push(sample_row(
        "point_get",
        E::DURABILITY,
        E::NAME,
        n,
        0.0,
        get_samples,
        0.0,
        format!(
            "{n} point reads from the seeded store (setup/teardown attributed to insert_single)"
        ),
    ));
    {
        let scan = Latency::from_nanos(scan_samples);
        rows.push(Row {
            engine: E::NAME,
            durability: E::DURABILITY,
            workload: "range_scan",
            setup_us: 0.0,
            exec: Some(scan),
            ops_per_s: n as f64 / (scan.p50 as f64 / 1e9),
            teardown_us: 0.0,
            notes: format!(
                "full forward scan of {n} entries; latency is per scan, throughput rows/s"
            ),
        });
    }

    // --- recovery (persistent engines only) ---
    if E::PERSISTENT {
        let (store, reopen_ns) = time_ns(|| E::open(&g1).expect("recover g1"));
        let (first, first_ns) = time_ns(|| store.get(&data[0].0).expect("recover read"));
        assert!(first.is_some(), "recovered store must serve the first key");
        let ((), rec_drop_ns) = time_ns(|| drop(store));
        rows.push(Row {
            engine: E::NAME,
            durability: E::DURABILITY,
            workload: "recovery",
            setup_us: 0.0,
            exec: Some(Latency::from_nanos(vec![reopen_ns + first_ns])),
            ops_per_s: 1e9 / (reopen_ns + first_ns) as f64,
            teardown_us: rec_drop_ns as f64 / 1000.0,
            notes: format!("reopen persisted store + first read ({n} entries on disk)"),
        });
    }

    // ================= Group 2: batch_insert / update / delete ==============
    let (store, open_ns) = time_ns(|| E::open(&g2).expect("open g2"));
    let g2_setup_us = open_ns as f64 / 1000.0;

    // --- batch insert: one durable atomic commit for the whole set ---
    let ((), batch_ns) = time_ns(|| store.batch_put(data).expect("batch_put"));
    rows.push(Row {
        engine: E::NAME,
        durability: E::DURABILITY,
        workload: "batch_insert",
        setup_us: g2_setup_us,
        exec: None,
        ops_per_s: n as f64 / (batch_ns as f64 / 1e9),
        teardown_us: 0.0,
        notes: format!("one atomic durable batch of {n}; percentiles n/a (single sample)"),
    });

    // --- update: overwrite every existing key (new value, same key) ---
    let mut update_samples = Vec::with_capacity(n);
    for (k, v) in data {
        let mut nv = v.clone();
        nv[0] ^= 0xff; // distinct payload, same key ⇒ logical update
        let (res, ns) = time_ns(|| store.put(k, &nv));
        res.expect("update");
        update_samples.push(ns);
    }
    rows.push(sample_row(
        "update",
        E::DURABILITY,
        E::NAME,
        n,
        g2_setup_us,
        update_samples,
        0.0,
        format!("{n} overwrites of existing keys (new version)"),
    ));

    // --- delete: remove every key ---
    let mut delete_samples = Vec::with_capacity(n);
    for (k, _) in data {
        let (res, ns) = time_ns(|| store.delete(k));
        res.expect("delete");
        delete_samples.push(ns);
    }
    let ((), g2_flush_ns) = time_ns(|| store.flush().expect("flush"));
    let ((), g2_drop_ns) = time_ns(|| drop(store));
    let g2_teardown_us = (g2_flush_ns + g2_drop_ns) as f64 / 1000.0;
    rows.push(sample_row(
        "delete",
        E::DURABILITY,
        E::NAME,
        n,
        g2_setup_us,
        delete_samples,
        g2_teardown_us,
        format!("{n} durable deletes"),
    ));
}

/// Best-effort host metadata captured at run time (never guessed: `unknown` if absent).
fn env_meta() -> String {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let hostname = read("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let os = read("/etc/os-release")
        .and_then(|s| {
            s.lines().find(|l| l.starts_with("PRETTY_NAME=")).map(|l| {
                l.trim_start_matches("PRETTY_NAME=")
                    .trim_matches('"')
                    .to_string()
            })
        })
        .unwrap_or_else(|| "unknown".into());
    let cpu = read("/proc/cpuinfo")
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split(':').nth(1))
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    let cores = std::thread::available_parallelism()
        .map(|c| c.get().to_string())
        .unwrap_or_else(|_| "unknown".into());
    format!(
        "host={hostname}; os=\"{os}\"; cpu=\"{cpu}\"; logical_cores={cores}; arch={}",
        std::env::consts::ARCH
    )
}

fn print_report(n: usize, seed: u64, scan_reps: usize, rows: &[Row]) {
    println!();
    println!("================================================================");
    println!(" storage_compare — percentile pass (Phase 0.2 §2–§3)");
    println!("================================================================");
    println!("env-id            : env-phase0-2026-12-17-a (see environment.md)");
    println!(
        "commit            : {}",
        option_env!("REDUNT_COMMIT").unwrap_or("see commit hash of this run")
    );
    println!("config            : dataset={n} records; seed=0x{seed:x}; scan_reps={scan_reps}; durability=per-commit as listed");
    println!("host              : {}", env_meta());
    println!("key/value encoding: redunt record_version_key + Record::encode v1 (identical bytes for all engines)");
    println!();
    println!(
        "{:<7} {:<34} {:<13} {:>10} {:>10} {:>10} {:>10} {:>10} {:>13} {:>11}",
        "engine",
        "durability",
        "workload",
        "setup_us",
        "p50_us",
        "p95_us",
        "p99_us",
        "max_us",
        "ops_per_s",
        "teardown_us"
    );
    println!("{}", "-".repeat(140));
    for r in rows {
        let (p50, p95, p99, max) = match &r.exec {
            Some(l) => (fmt_us(l.p50), fmt_us(l.p95), fmt_us(l.p99), fmt_us(l.max)),
            None => ("-".into(), "-".into(), "-".into(), "-".into()),
        };
        println!(
            "{:<7} {:<34} {:<13} {:>10} {:>10} {:>10} {:>10} {:>10} {:>13} {:>11}  {}",
            r.engine,
            r.durability,
            r.workload,
            fmt_f(r.setup_us),
            p50,
            p95,
            p99,
            max,
            fmt_ops(r.ops_per_s),
            fmt_f(r.teardown_us),
            r.notes
        );
    }
    println!("{}", "-".repeat(140));
    println!(
        "notes: memory is NOT durability-equivalent (in-process, no fsync) — a lower bound only."
    );
    println!("notes: RocksDB is out of scope on this host (see environment.md §3); no row is fabricated.");
    println!();
}

/// Format nanoseconds as microseconds with 1 decimal.
fn fmt_us(ns: u64) -> String {
    format!("{:.1}", ns as f64 / 1000.0)
}

/// Format a microsecond value with 1 decimal.
fn fmt_f(us: f64) -> String {
    format!("{us:.1}")
}

/// Format a throughput value with thousands separators avoided (plain number).
fn fmt_ops(ops: f64) -> String {
    if ops.is_finite() {
        format!("{ops:.0}")
    } else {
        "inf".into()
    }
}

fn main() {
    let n: usize = std::env::var("REDUNT_BENCH_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000);
    let scan_reps: usize = std::env::var("REDUNT_BENCH_SCAN_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);

    let data = dataset(n);
    let root = tempfile::tempdir().expect("tempdir for engine stores");
    let mut rows = Vec::new();

    // redb is the ADR-001 baseline; the rest are ordered so the baseline prints first.
    run_engine::<Memory>(root.path(), &data, scan_reps, &mut rows);
    run_engine::<Redb>(root.path(), &data, scan_reps, &mut rows);
    run_engine::<Fjall>(root.path(), &data, scan_reps, &mut rows);
    run_engine::<Sqlite>(root.path(), &data, scan_reps, &mut rows);

    print_report(n, SEED, scan_reps, &rows);
}
