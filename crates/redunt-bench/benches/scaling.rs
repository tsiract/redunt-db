//! Core scaling under concurrency (Exp.6; `PLAN.md` §11, ADR-005).
//!
//! A dedicated percentile pass mirroring `transactions.rs`: reads and writes are
//! run on `T` OS threads against one shared `TransactionManager`, every raw
//! per-operation sample is kept, and nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`) plus throughput, memory (RSS) and host metadata are
//! reported. The point is the *shape* of the scaling curve, so each workload is
//! reported once per thread count.
//!
//! | Workload | Threads | Measures |
//! |----------|---------|----------|
//! | multi_reader_t{1,2,4,8} | 1,2,4,8 | snapshot reads on disjoint ids; readers take no lock |
//! | multi_writer_t{1,2,4,8} | 1,2,4,8 | disjoint single-record commits; commits serialise on the commit critical section + one WAL fsync |
//! | rw_reads_t{2,4,8} / rw_writes_t{2,4,8} | split | half readers, half writers running **concurrently** |
//!
//! Datasets are sized through [`redunt_bench::tiers::pick`]. Durability is never
//! weakened: every commit still pays the WAL fsync.

use std::path::Path;
use std::thread;

use redunt_bench::stats::{time_ns, Latency};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_storage::{MemoryStore, StorageEngine};
use redunt_tx::TransactionManager;

/// Logical table id stamped into every record version.
const TABLE_ID: u64 = 1;

/// The thread counts the scaling curve is sampled at.
const THREAD_COUNTS: [usize; 4] = [1, 2, 4, 8];
/// Workload names for the reader sweep (must stay in step with `THREAD_COUNTS`).
const READER_NAMES: [&str; 4] = [
    "multi_reader_t1",
    "multi_reader_t2",
    "multi_reader_t4",
    "multi_reader_t8",
];
/// Workload names for the writer sweep.
const WRITER_NAMES: [&str; 4] = [
    "multi_writer_t1",
    "multi_writer_t2",
    "multi_writer_t4",
    "multi_writer_t8",
];
/// The (even) total thread counts for the mixed read/write contention sweep.
const CONTENTION_COUNTS: [usize; 3] = [2, 4, 8];
/// Workload names for the contention reader half.
const CONTENTION_READ_NAMES: [&str; 3] = ["rw_reads_t2", "rw_reads_t4", "rw_reads_t8"];
/// Workload names for the contention writer half.
const CONTENTION_WRITE_NAMES: [&str; 3] = ["rw_writes_t2", "rw_writes_t4", "rw_writes_t8"];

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

/// Run `readers` copies of `read_fn` and `writers` copies of `write_fn` **at the
/// same time**, returning their merged samples separately.
fn parallel_roles<R, W>(
    readers: usize,
    writers: usize,
    read_fn: R,
    write_fn: W,
) -> (Vec<u64>, Vec<u64>)
where
    R: Fn() -> Vec<u64> + Sync,
    W: Fn() -> Vec<u64> + Sync,
{
    thread::scope(|scope| {
        let read_handles: Vec<_> = (0..readers).map(|_| scope.spawn(&read_fn)).collect();
        let write_handles: Vec<_> = (0..writers).map(|_| scope.spawn(&write_fn)).collect();
        let reads: Vec<u64> = read_handles
            .into_iter()
            .flat_map(|h| h.join().expect("reader thread panicked"))
            .collect();
        let writes: Vec<u64> = write_handles
            .into_iter()
            .flat_map(|h| h.join().expect("writer thread panicked"))
            .collect();
        (reads, writes)
    })
}

fn fresh_manager_memory(dir: &Path) -> TransactionManager<MemoryStore> {
    std::fs::create_dir_all(dir).expect("create bench dir");
    let (mgr, _) = TransactionManager::open(MemoryStore::new(), dir.join("redunt.wal"), TABLE_ID)
        .expect("open");
    mgr
}

/// Seed `n` committed records in one transaction, returning their ids.
fn seed<S: StorageEngine>(mgr: &TransactionManager<S>, n: u64) -> Vec<RecordId> {
    let mut tx = mgr.begin();
    let ids = (0..n)
        .map(|i| tx.insert(fields(i as i64)).expect("seed insert"))
        .collect();
    tx.commit().expect("seed commit");
    ids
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
    println!(" core scaling under concurrency — percentile pass (Exp.6)");
    println!("================================================================");
    println!("env-id            : (see environment.md; Exp.6 run)");
    println!(
        "commit            : {}",
        option_env!("REDUNT_COMMIT").unwrap_or("see commit hash of this run")
    );
    println!(
        "tier              : {} (REDUNT_BENCH_TIER=full / REDUNT_BENCH_FULL=1 enables heavy)",
        if redunt_bench::tiers::heavy() {
            "heavy"
        } else {
            "reduced"
        }
    );
    println!("host              : {}", env_meta());
    println!(
        "memory (VmRSS)    : start {} KiB -> end {} KiB (delta {} KiB)",
        rss_start_kib,
        rss_end_kib,
        rss_end_kib as i64 - rss_start_kib as i64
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

/// Read `n` ids round-robin from `ids`, timing each, into a sample vector.
fn read_samples<S: StorageEngine>(
    mgr: &TransactionManager<S>,
    ids: &[RecordId],
    n: usize,
) -> Vec<u64> {
    let mut local = Vec::with_capacity(n);
    for i in 0..n {
        let id = ids[i % ids.len()];
        let (_, ns) = time_ns(|| {
            mgr.read(id).expect("read");
        });
        local.push(ns);
    }
    local
}

/// Commit `n` disjoint single-record transactions, timing each.
fn write_samples<S: StorageEngine>(mgr: &TransactionManager<S>, n: usize) -> Vec<u64> {
    let mut local = Vec::with_capacity(n);
    for i in 0..n {
        let (_, ns) = time_ns(|| {
            let mut tx = mgr.begin();
            tx.insert(fields(i as i64)).expect("insert");
            tx.commit().expect("commit");
        });
        local.push(ns);
    }
    local
}

fn main() {
    let root = tempfile::tempdir().expect("tempdir for bench stores");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    let n_records: usize = redunt_bench::tiers::pick(5_000, 50_000);
    let reads_per: usize = redunt_bench::tiers::pick(20_000, 100_000);
    let writes_per: usize = redunt_bench::tiers::pick(25, 200);

    let mgr = fresh_manager_memory(&root.path().join("scaling"));
    let (ids, seed_ns) = time_ns(|| seed(&mgr, n_records as u64));
    rows.push(batch_row(
        "seed_load",
        "memory",
        n_records as u64,
        seed_ns,
        "rows/s",
        format!("seed {n_records} records in one committed tx (a single WAL fsync for the batch)"),
    ));

    // multi_reader: snapshot reads on disjoint ids, T threads.
    for (i, &threads) in THREAD_COUNTS.iter().enumerate() {
        let samples = parallel(threads, || read_samples(&mgr, &ids, reads_per));
        let total = samples.len() as u64;
        rows.push(lat_row(
            READER_NAMES[i],
            "memory",
            total,
            Latency::from_nanos(samples),
            "reads/s",
            format!(
                "{threads} reader thread(s) x {reads_per} snapshot reads over {n_records} records; \
                 readers take no lock"
            ),
        ));
    }

    // multi_writer: disjoint single-record commits, T threads.
    for (i, &threads) in THREAD_COUNTS.iter().enumerate() {
        let samples = parallel(threads, || write_samples(&mgr, writes_per));
        let total = samples.len() as u64;
        rows.push(lat_row(
            WRITER_NAMES[i],
            "memory",
            total,
            Latency::from_nanos(samples),
            "tx/s",
            format!(
                "{threads} writer thread(s) x {writes_per} disjoint single-record commits; commits \
                 serialise on the commit critical section + one WAL fsync each"
            ),
        ));
    }

    // read/write contention: half readers and half writers running concurrently.
    for (i, &threads) in CONTENTION_COUNTS.iter().enumerate() {
        let readers = threads / 2;
        let writers = threads - readers;
        let (reads, writes) = parallel_roles(
            readers,
            writers,
            || read_samples(&mgr, &ids, reads_per),
            || write_samples(&mgr, writes_per),
        );
        rows.push(lat_row(
            CONTENTION_READ_NAMES[i],
            "memory",
            reads.len() as u64,
            Latency::from_nanos(reads),
            "reads/s",
            format!("{readers} readers x {reads_per} while {writers} writers commit concurrently"),
        ));
        rows.push(lat_row(
            CONTENTION_WRITE_NAMES[i],
            "memory",
            writes.len() as u64,
            Latency::from_nanos(writes),
            "tx/s",
            format!(
                "{writers} writers x {writes_per} commits against {readers} concurrent readers"
            ),
        ));
    }

    let rss_end = rss_kib();
    print_report(&rows, rss_start, rss_end);
}
