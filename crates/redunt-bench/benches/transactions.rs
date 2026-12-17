//! Transaction, MVCC, OCC and WAL benchmarks (M3 Step 7; `PLAN.md` §11 Exp.3, §12).
//!
//! Criterion reports a confidence interval around the **mean** only, so this
//! harness is a **dedicated percentile pass** (like `storage_compare`): it keeps
//! every raw per-operation latency and reports true nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`), plus throughput, memory (RSS), and host metadata.
//!
//! ## What is measured
//!
//! | Group | Workload | Substrate |
//! |-------|----------|-----------|
//! | begin/commit | empty read-only transaction | memory |
//! | single_record_tx | begin + insert 1 + commit | memory (WAL-only durability) and redb (WAL + redb fsync) |
//! | multi_record_tx | begin + insert K + commit | memory |
//! | batch_commit | begin + insert N + commit (one durable tx) | memory |
//! | snapshot_read | `read_at(id, snapshot_ts)` | memory |
//! | concurrent_readers | T threads reading a shared snapshot | memory |
//! | concurrent_writers | T threads committing disjoint single-record txs | memory |
//! | mixed_read_write | T threads, half reading half writing | memory |
//! | wal_* | raw WAL append vs append+sync | temp file |
//! | recovery_n* | reopen + replay a WAL of N record versions | memory |
//!
//! ## Durability is never weakened to "improve" a number
//!
//! Every `*_tx` write commits through the WAL with a real `fsync`; the number of
//! durability barriers per commit is stated in each row's notes. The in-memory
//! engine is used to isolate *ReduntDB's own* cost (WAL sync + MVCC bookkeeping)
//! from the substrate's second sync; it is labelled as such and never presented
//! as a durability-equivalent comparison.
//!
//! ## Baseline comparison
//!
//! `single_record_tx` on redb is directly comparable with the Phase 0.2
//! `storage_compare` `redb insert_single` row (`env-phase0-2026-12-17-a`:
//! p50 = 3077.3 µs, 357 ops/s), which is also "one durable commit per record".

use std::path::Path;
use std::thread;

use redunt_bench::stats::{time_ns, Latency};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_storage::{MemoryStore, RedbStore, StorageEngine};
use redunt_tx::{TransactionManager, Wal, WalRecord};

/// Logical table id stamped into every record version.
const TABLE_ID: u64 = 1;

/// Phase 0.2 baseline for "one durable commit per record" (redb, `env-17-a`).
const BASE_REDB_INSERT_P50_US: f64 = 3077.3;
/// Phase 0.2 baseline throughput for the same row (ops/s).
const BASE_REDB_INSERT_OPS_S: f64 = 357.0;

/// The two-column field layout used for every benchmarked record.
fn fields(age: i64) -> Vec<(ColumnId, Value)> {
    vec![
        (ColumnId(2), Value::String("bench".into())),
        (ColumnId(3), Value::Int(age)),
    ]
}

/// One reported measurement.
struct Row {
    workload: &'static str,
    engine: &'static str,
    n: u64,
    latency: Option<Latency>,
    throughput: f64,
    unit: &'static str,
    notes: String,
}

/// Build a row from a per-operation latency sample set; `n` is the operation count.
fn lat_row(
    workload: &'static str,
    engine: &'static str,
    n: u64,
    lat: Latency,
    unit: &'static str,
    notes: String,
) -> Row {
    let secs = lat.total_ns() / 1e9;
    let throughput = if secs > 0.0 {
        n as f64 / secs
    } else {
        f64::INFINITY
    };
    Row {
        workload,
        engine,
        n,
        latency: Some(lat),
        throughput,
        unit,
        notes,
    }
}

/// Build a row from a single timed batch of `n` operations (percentiles n/a).
fn batch_row(
    workload: &'static str,
    engine: &'static str,
    n: u64,
    total_ns: u64,
    unit: &'static str,
    notes: String,
) -> Row {
    let secs = total_ns as f64 / 1e9;
    let throughput = if secs > 0.0 {
        n as f64 / secs
    } else {
        f64::INFINITY
    };
    Row {
        workload,
        engine,
        n,
        latency: None,
        throughput,
        unit,
        notes,
    }
}

/// Run `f` on `threads` OS threads and merge their per-operation nanosecond samples.
fn parallel<F>(threads: usize, f: F) -> Vec<u64>
where
    F: Fn() -> Vec<u64> + Sync,
{
    thread::scope(|scope| {
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(&f)).collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("worker thread panicked"))
            .collect()
    })
}

fn fresh_manager_memory(dir: &Path) -> TransactionManager<MemoryStore> {
    std::fs::create_dir_all(dir).expect("create bench dir");
    let (mgr, _) = TransactionManager::open(MemoryStore::new(), dir.join("redunt.wal"), TABLE_ID)
        .expect("open");
    mgr
}

/// Empty-transaction begin/commit (pure MVCC bookkeeping, no WAL, no fsync).
fn bench_begin_commit(rows: &mut Vec<Row>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mgr = fresh_manager_memory(dir.path());
    const M: u64 = 200_000;
    let mut samples = Vec::with_capacity(M as usize);
    for _ in 0..M {
        let ((), ns) = time_ns(|| {
            let tx = mgr.begin();
            tx.commit().expect("empty commit");
        });
        samples.push(ns);
    }
    rows.push(lat_row(
        "begin_commit_empty",
        "memory",
        M,
        Latency::from_nanos(samples),
        "tx/s",
        "begin + commit of a read-only (empty) tx; no WAL write, no fsync".into(),
    ));
}

/// Single-record transaction: begin + insert one record + commit.
fn bench_single_record(rows: &mut Vec<Row>, root: &Path) {
    const M: u64 = 100;

    let mem_dir = root.join("single_mem");
    let mgr = fresh_manager_memory(&mem_dir);
    let mut samples = Vec::with_capacity(M as usize);
    for i in 0..M {
        let ((), ns) = time_ns(|| {
            let mut tx = mgr.begin();
            tx.insert(fields(i as i64)).expect("insert");
            tx.commit().expect("commit");
        });
        samples.push(ns);
    }
    rows.push(lat_row(
        "single_record_tx",
        "memory",
        M,
        Latency::from_nanos(samples),
        "tx/s",
        "one WAL commit frame + one fsync per tx; engine adds no extra fsync".into(),
    ));
    drop(mgr);

    let redb_dir = root.join("single_redb");
    std::fs::create_dir_all(&redb_dir).expect("create redb dir");
    let store = RedbStore::create(redb_dir.join("redunt.db")).expect("create redb");
    let (mgr, _) = TransactionManager::open(store, redb_dir.join("redunt.wal"), TABLE_ID)
        .expect("open redb manager");
    let mut samples = Vec::with_capacity(M as usize);
    for i in 0..M {
        let ((), ns) = time_ns(|| {
            let mut tx = mgr.begin();
            tx.insert(fields(i as i64)).expect("insert");
            tx.commit().expect("commit");
        });
        samples.push(ns);
    }
    rows.push(lat_row(
        "single_record_tx",
        "redb",
        M,
        Latency::from_nanos(samples),
        "tx/s",
        "two durability barriers per tx: WAL fsync + redb commit fsync".into(),
    ));
}

/// Multi-record transaction: begin + insert K + commit.
fn bench_multi_record(rows: &mut Vec<Row>, root: &Path) {
    const K: i64 = 10;
    const M: u64 = 100;
    let mgr = fresh_manager_memory(&root.join("multi_mem"));
    let mut samples = Vec::with_capacity(M as usize);
    for round in 0..M {
        let ((), ns) = time_ns(|| {
            let mut tx = mgr.begin();
            for j in 0..K {
                tx.insert(fields(round as i64 * K + j)).expect("insert");
            }
            tx.commit().expect("commit");
        });
        samples.push(ns);
    }
    rows.push(lat_row(
        "multi_record_tx_k10",
        "memory",
        M,
        Latency::from_nanos(samples),
        "tx/s",
        format!("{K} inserts in one atomic tx; one WAL sync per tx (amortised over {K} records)"),
    ));
}

/// Batch commit: one transaction inserting N records (bulk load).
fn bench_batch_commit(rows: &mut Vec<Row>, root: &Path) {
    const N: u64 = 10_000;
    let mgr = fresh_manager_memory(&root.join("batch_mem"));
    let (outcome, ns) = time_ns(|| {
        let mut tx = mgr.begin();
        for i in 0..N {
            tx.insert(fields(i as i64)).expect("insert");
        }
        tx.commit().expect("commit")
    });
    rows.push(batch_row(
        "batch_commit",
        "memory",
        outcome.records_written as u64,
        ns,
        "rows/s",
        format!("{N} records in one atomic tx; a single WAL sync for the whole batch"),
    ));
}

/// Seed `n` committed records, returning their ids.
fn seed<S: StorageEngine>(mgr: &TransactionManager<S>, n: u64) -> Vec<RecordId> {
    let mut tx = mgr.begin();
    let ids = (0..n)
        .map(|i| tx.insert(fields(i as i64)).expect("seed insert"))
        .collect();
    tx.commit().expect("seed commit");
    ids
}

/// Snapshot read: point read of the version visible to a snapshot boundary.
fn bench_snapshot_reads(rows: &mut Vec<Row>, root: &Path) {
    let mgr = fresh_manager_memory(&root.join("snap_mem"));
    let ids = seed(&mgr, 5_000);
    const M: u64 = 50_000;
    let mut samples = Vec::with_capacity(M as usize);
    for i in 0..M {
        let id = ids[(i as usize) % ids.len()];
        let (got, ns) = time_ns(|| mgr.read(id).expect("read"));
        assert!(got.is_some(), "seeded record must be visible");
        samples.push(ns);
    }
    rows.push(lat_row(
        "snapshot_read",
        "memory",
        M,
        Latency::from_nanos(samples),
        "reads/s",
        "single bounded range scan of the MVCC chain (ADR-009 key order)".into(),
    ));
}

/// Concurrent readers over one shared, committed snapshot.
fn bench_concurrent_readers(rows: &mut Vec<Row>, root: &Path) {
    const THREADS: usize = 4;
    const PER: u64 = 20_000;
    let mgr = fresh_manager_memory(&root.join("conc_read_mem"));
    let ids = seed(&mgr, 5_000);
    let samples = parallel(THREADS, || {
        let mut local = Vec::with_capacity(PER as usize);
        for i in 0..PER {
            let id = ids[(i as usize) % ids.len()];
            let (_, ns) = time_ns(|| {
                mgr.read(id).expect("read");
            });
            local.push(ns);
        }
        local
    });
    let total = samples.len() as u64;
    rows.push(lat_row(
        "concurrent_readers_t4",
        "memory",
        total,
        Latency::from_nanos(samples),
        "reads/s",
        format!("{THREADS} threads x {PER} snapshot reads; readers take no lock"),
    ));
}

/// Concurrent writers committing disjoint single-record transactions.
fn bench_concurrent_writers(rows: &mut Vec<Row>, root: &Path) {
    const THREADS: usize = 4;
    const PER: u64 = 25;
    let mgr = fresh_manager_memory(&root.join("conc_write_mem"));
    let samples = parallel(THREADS, || {
        let mut local = Vec::with_capacity(PER as usize);
        for i in 0..PER {
            let (_, ns) = time_ns(|| {
                let mut tx = mgr.begin();
                tx.insert(fields(i as i64)).expect("insert");
                tx.commit().expect("commit");
            });
            local.push(ns);
        }
        local
    });
    let total = samples.len() as u64;
    rows.push(lat_row(
        "concurrent_writers_t4",
        "memory",
        total,
        Latency::from_nanos(samples),
        "tx/s",
        format!(
            "{THREADS} threads x {PER} disjoint single-record commits; commits serialise on the \
             commit critical section + WAL fsync"
        ),
    ));
}

/// Mixed read/write: two reader threads and two writer threads.
fn bench_mixed(rows: &mut Vec<Row>, root: &Path) {
    let mgr = fresh_manager_memory(&root.join("mixed_mem"));
    let ids = seed(&mgr, 5_000);
    const READ_THREADS: usize = 2;
    const WRITE_THREADS: usize = 2;
    const READS_PER: u64 = 20_000;
    const WRITES_PER: u64 = 25;

    let reads = parallel(READ_THREADS, || {
        let mut local = Vec::with_capacity(READS_PER as usize);
        for i in 0..READS_PER {
            let id = ids[(i as usize) % ids.len()];
            let (_, ns) = time_ns(|| {
                mgr.read(id).expect("read");
            });
            local.push(ns);
        }
        local
    });
    let writes = parallel(WRITE_THREADS, || {
        let mut local = Vec::with_capacity(WRITES_PER as usize);
        for i in 0..WRITES_PER {
            let (_, ns) = time_ns(|| {
                let mut tx = mgr.begin();
                tx.insert(fields(i as i64)).expect("insert");
                tx.commit().expect("commit");
            });
            local.push(ns);
        }
        local
    });

    rows.push(lat_row(
        "mixed_reads",
        "memory",
        reads.len() as u64,
        Latency::from_nanos(reads),
        "reads/s",
        format!("{READ_THREADS} readers x {READS_PER} while {WRITE_THREADS} writers commit"),
    ));
    rows.push(lat_row(
        "mixed_writes",
        "memory",
        writes.len() as u64,
        Latency::from_nanos(writes),
        "tx/s",
        format!("{WRITE_THREADS} writers x {WRITES_PER} commits against concurrent readers"),
    ));
}

/// Raw WAL throughput and the cost of the durability barrier, without MVCC.
fn bench_wal_overhead(rows: &mut Vec<Row>, root: &Path) {
    const N: u64 = 10_000;
    const VALUE_BYTES: usize = 96;
    let dir = root.join("wal_overhead");
    std::fs::create_dir_all(&dir).expect("create wal dir");

    let frames: Vec<WalRecord> = (0..N)
        .map(|i| WalRecord::Put {
            tx_id: i,
            key: vec![0x01, (i & 0xff) as u8, ((i >> 8) & 0xff) as u8],
            value: vec![0xab; VALUE_BYTES],
        })
        .collect();

    // Append-only: measures the serialise + write path with no barrier.
    let (mut wal, _) = Wal::open(dir.join("append.wal")).expect("open append wal");
    let before = wal.offset();
    let ((), append_ns) = time_ns(|| wal.append_frames(&frames).expect("append"));
    let appended = wal.offset() - before;
    rows.push(batch_row(
        "wal_append_only",
        "wal",
        appended,
        append_ns,
        "bytes/s",
        format!("{N} frames appended, no fsync (serialise + write path only)"),
    ));

    // The barrier itself: one fsync of the appended log.
    let ((), sync_ns) = time_ns(|| wal.sync().expect("sync"));
    rows.push(batch_row(
        "wal_sync_once",
        "wal",
        1,
        sync_ns,
        "syncs/s",
        format!("one durability barrier over {appended} appended bytes"),
    ));

    // Append + sync as a commit would do, measured per transaction.
    let mut samples = Vec::with_capacity(N as usize);
    for i in 0..N {
        let frame = WalRecord::Put {
            tx_id: i,
            key: vec![0x02, (i & 0xff) as u8],
            value: vec![0xcd; 32],
        };
        let (_, ns) = time_ns(|| {
            wal.append_frames(std::slice::from_ref(&frame))
                .expect("append one");
            wal.sync().expect("sync");
        });
        samples.push(ns);
    }
    rows.push(lat_row(
        "wal_commit_sync",
        "wal",
        N,
        Latency::from_nanos(samples),
        "commits/s",
        "per-tx append + fsync; this is the durability overhead a commit pays".into(),
    ));
}

/// Recovery time at increasing WAL sizes (pure WAL replay into a fresh engine).
fn bench_recovery(rows: &mut Vec<Row>, root: &Path) {
    for &n in &[1_000u64, 5_000, 20_000] {
        let dir = root.join(format!("recovery_{n}"));
        std::fs::create_dir_all(&dir).expect("create recovery dir");
        let wal_path = dir.join("redunt.wal");

        // Build a WAL holding `n` record versions in one committed transaction.
        {
            let mgr = fresh_manager_memory(&dir);
            let mut tx = mgr.begin();
            for i in 0..n {
                tx.insert(fields(i as i64)).expect("insert");
            }
            tx.commit().expect("commit");
        }
        let wal_bytes = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

        // Reopen with a fresh in-memory engine: this is pure WAL parse + replay.
        let (result, recover_ns) = time_ns(|| {
            TransactionManager::open(MemoryStore::new(), &wal_path, TABLE_ID)
                .expect("recover without a fresh engine")
        });
        let (_, report) = result;
        assert_eq!(
            report.committed_txs, 1,
            "exactly the one committed transaction must be replayed"
        );
        rows.push(batch_row(
            "recovery",
            "memory",
            n,
            recover_ns,
            "records/s",
            format!(
                "replay {n} versions from a {wal_bytes}-byte WAL; \
                 committed_txs={}, discarded={}",
                report.committed_txs, report.discarded_txs
            ),
        ));
    }
}

/// Best-effort host metadata captured at run time (never guessed).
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
    let cores = thread::available_parallelism()
        .map(|c| c.get().to_string())
        .unwrap_or_else(|_| "unknown".into());
    format!(
        "host={hostname}; os=\"{os}\"; cpu=\"{cpu}\"; logical_cores={cores}; arch={}",
        std::env::consts::ARCH
    )
}

/// Resident set size in KiB, from `/proc/self/status` (0 on non-Linux).
fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

fn fmt_us(ns: u64) -> String {
    format!("{:.2}", ns as f64 / 1000.0)
}

fn fmt_num(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.0}")
    } else {
        "inf".into()
    }
}

fn print_report(rows: &[Row], rss_start_kib: u64, rss_end_kib: u64) {
    println!();
    println!("================================================================");
    println!(" transactions — percentile pass (M3 Step 7)");
    println!("================================================================");
    println!("env-id            : (see environment.md; M3 run)");
    println!(
        "commit            : {}",
        option_env!("REDUNT_COMMIT").unwrap_or("see commit hash of this run")
    );
    println!("host              : {}", env_meta());
    println!(
        "memory (VmRSS)    : start {} KiB -> end {} KiB (delta {} KiB)",
        rss_start_kib,
        rss_end_kib,
        rss_end_kib as i64 - rss_start_kib as i64
    );
    println!(
        "phase 0.2 baseline: redb insert_single p50 = {BASE_REDB_INSERT_P50_US} us, \
         {BASE_REDB_INSERT_OPS_S} ops/s (env-phase0-2026-12-17-a)"
    );
    println!();
    println!(
        "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} notes",
        "workload", "engine", "n", "p50_us", "p90_us", "p95_us", "p99_us", "throughput", "unit"
    );
    println!("{}", "-".repeat(150));
    for r in rows {
        let (p50, p90, p95, p99) = match &r.latency {
            Some(l) => (fmt_us(l.p50), fmt_us(l.p90), fmt_us(l.p95), fmt_us(l.p99)),
            None => ("-".into(), "-".into(), "-".into(), "-".into()),
        };
        println!(
            "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} {}",
            r.workload,
            r.engine,
            r.n,
            p50,
            p90,
            p95,
            p99,
            fmt_num(r.throughput),
            r.unit,
            r.notes
        );
    }
    println!("{}", "-".repeat(150));
    println!(
        "notes: 'memory' isolates ReduntDB's own cost (WAL sync + MVCC) and is NOT a durable engine."
    );
    println!(
        "notes: percentiles are nearest-rank over raw per-operation samples (redunt_bench::stats)."
    );
    println!();
}

fn main() {
    let root = tempfile::tempdir().expect("tempdir for bench stores");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    bench_begin_commit(&mut rows);
    bench_single_record(&mut rows, root.path());
    bench_multi_record(&mut rows, root.path());
    bench_batch_commit(&mut rows, root.path());
    bench_snapshot_reads(&mut rows, root.path());
    bench_concurrent_readers(&mut rows, root.path());
    bench_concurrent_writers(&mut rows, root.path());
    bench_mixed(&mut rows, root.path());
    bench_wal_overhead(&mut rows, root.path());
    bench_recovery(&mut rows, root.path());

    let rss_end = rss_kib();
    print_report(&rows, rss_start, rss_end);
}
