//! Partitioning and rebalance-movement benchmarks (Exp.7 + REC-4; ADR-007).
//!
//! A percentile pass in the same shape as `transactions.rs`: every workload keeps
//! its raw samples and reports nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`), plus throughput, memory (RSS) and host metadata.
//!
//! | Workload | Measures |
//! |----------|----------|
//! | node_add | the fraction of virtual partitions rendezvous (HRW) moves when one node joins — must be ~1/(N+1) |
//! | node_remove | the fraction moved when one node departs — only its ~1/N must move |
//! | vs_modulo | the fraction `hash % N -> hash % (N+1)` moves — the near-total remap rendezvous avoids |
//! | hash_spread | routing cost and balance of string keys over the virtual partitions |
//! | uuidv7_spread | the same for UUIDv7-shaped ids (the real record-identity distribution) |
//!
//! Movement is **whole-virtual-partition** quantised (the migration unit), so the
//! fractions are computed over the VP space directly; the simulator does no IO.
//! Datasets are sized through [`redunt_bench::tiers::pick`].

use std::hint::black_box;

use redunt_bench::stats::{time_ns, Latency};
use redunt_bench::SplitMix64;
use redunt_partition::{
    hash_bytes, plan_rebalance, vp_for_key, NodeId, PartitionMap, DEFAULT_REPLICATION_FACTOR,
    DEFAULT_VP_COUNT,
};

/// The nodes `0..n` for a cluster of `n` members.
fn node_range(n: u64) -> Vec<NodeId> {
    (0..n).map(NodeId::new).collect()
}

/// The `(distinct, max, mean)` summary of a per-VP key histogram.
fn histogram_stats(hist: &[u64]) -> (usize, u64, f64) {
    let distinct = hist.iter().filter(|&&c| c > 0).count();
    let max = hist.iter().copied().max().unwrap_or(0);
    let total: u64 = hist.iter().sum();
    let mean = if hist.is_empty() {
        0.0
    } else {
        total as f64 / hist.len() as f64
    };
    (distinct, max, mean)
}

/// A deterministic UUIDv7-shaped 16-byte id (version/variant bits stamped).
fn uuid_v7_bytes(rng: &mut SplitMix64) -> [u8; 16] {
    let hi = rng.next_u64();
    let lo = rng.next_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&lo.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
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
    let cores = std::thread::available_parallelism()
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
    println!(" partitioning & rebalance movement — percentile pass (Exp.7 / REC-4)");
    println!("================================================================");
    println!("env-id            : (see environment.md; Exp.7 run)");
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
        "notes: movement is quantised to whole virtual partitions (the migration unit); the simulator does no IO."
    );
    println!(
        "notes: percentiles are nearest-rank over raw per-operation samples (redunt_bench::stats)."
    );
    println!();
}

fn main() {
    let _dir = tempfile::tempdir().expect("tempdir");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    let vp_count: u32 = redunt_bench::tiers::pick(DEFAULT_VP_COUNT as usize, 65_536) as u32;
    let n_nodes: u64 = redunt_bench::tiers::pick(8, 32) as u64;
    let seed = 0xBEEF_u64;
    let rf = DEFAULT_REPLICATION_FACTOR;

    // node_add: rendezvous must move only ~1/(N+1) of the VP space.
    let before_nodes = node_range(n_nodes);
    let before = PartitionMap::build(&before_nodes, vp_count, rf, seed).expect("build map");
    let mut add_target = before_nodes.clone();
    add_target.push(NodeId::new(n_nodes));
    let (plan, ns) = time_ns(|| plan_rebalance(&before, &add_target, rf, seed).expect("plan"));
    assert!(plan.vps_moved() > 0, "adding a node must move some VPs");
    rows.push(batch_row(
        "node_add",
        "rendezvous",
        u64::from(vp_count),
        ns,
        "vps/s",
        format!(
            "add one node to {n_nodes}: {} of {vp_count} VPs move ({:.4} of the space); \
             rendezvous moves ~1/(N+1)",
            plan.vps_moved(),
            plan.fraction()
        ),
    ));

    // node_remove: only the departing node's ~1/N must move.
    let full_nodes = node_range(n_nodes + 1);
    let before_full = PartitionMap::build(&full_nodes, vp_count, rf, seed).expect("build map");
    let remove_target = node_range(n_nodes);
    let (plan, ns) =
        time_ns(|| plan_rebalance(&before_full, &remove_target, rf, seed).expect("plan"));
    assert!(plan.vps_moved() > 0, "removing a node must move some VPs");
    rows.push(batch_row(
        "node_remove",
        "rendezvous",
        u64::from(vp_count),
        ns,
        "vps/s",
        format!(
            "remove one node from {}: {} of {vp_count} VPs move ({:.4}); only the departing node's \
             ~1/N must move",
            n_nodes + 1,
            plan.vps_moved(),
            plan.fraction()
        ),
    ));

    // vs_modulo: the fraction `hash % N -> hash % (N+1)` moves (modulo is disallowed).
    let (moved, ns) = time_ns(|| {
        let mut moved = 0u64;
        for vp in 0..vp_count {
            let bytes = vp.to_le_bytes();
            if hash_bytes(&bytes) % n_nodes != hash_bytes(&bytes) % (n_nodes + 1) {
                moved += 1;
            }
        }
        moved
    });
    rows.push(batch_row(
        "vs_modulo",
        "modulo",
        u64::from(vp_count),
        ns,
        "vps/s",
        format!(
            "hash%N -> hash%(N+1) moves {moved} of {vp_count} VPs ({:.4}); the near-total remap \
             rendezvous avoids (modulo is disallowed, ADR-007 §4)",
            moved as f64 / f64::from(vp_count)
        ),
    ));

    // hash_spread: routing cost and balance of string keys.
    let n_keys: usize = redunt_bench::tiers::pick(100_000, 1_000_000);
    let keys: Vec<Vec<u8>> = (0..n_keys).map(|i| format!("k{i}").into_bytes()).collect();
    let mut hist = vec![0u64; vp_count as usize];
    let mut samples = Vec::with_capacity(n_keys);
    for key in &keys {
        let (vp, ns) = time_ns(|| vp_for_key(key, vp_count));
        black_box(&vp);
        hist[vp.get() as usize] += 1;
        samples.push(ns);
    }
    let (distinct, max, mean) = histogram_stats(&hist);
    let load_ratio = max as f64 / mean;
    rows.push(lat_row(
        "hash_spread",
        "fnv1a+mix",
        n_keys as u64,
        Latency::from_nanos(samples),
        "keys/s",
        format!(
            "route {n_keys} string keys over {vp_count} VPs: {distinct} non-empty VPs, max {max} vs \
             mean {mean:.1} ({load_ratio:.2}x)"
        ),
    ));

    // uuidv7_spread: the real record-identity distribution.
    let mut rng = SplitMix64::new(0x5eed_0007);
    let ids: Vec<[u8; 16]> = (0..n_keys).map(|_| uuid_v7_bytes(&mut rng)).collect();
    let mut hist = vec![0u64; vp_count as usize];
    let mut samples = Vec::with_capacity(n_keys);
    for id in &ids {
        let (vp, ns) = time_ns(|| vp_for_key(id, vp_count));
        black_box(&vp);
        hist[vp.get() as usize] += 1;
        samples.push(ns);
    }
    let (distinct, max, mean) = histogram_stats(&hist);
    let load_ratio = max as f64 / mean;
    rows.push(lat_row(
        "uuidv7_spread",
        "fnv1a+mix",
        n_keys as u64,
        Latency::from_nanos(samples),
        "keys/s",
        format!(
            "route {n_keys} UUIDv7 ids over {vp_count} VPs: {distinct} non-empty VPs, max {max} vs \
             mean {mean:.1} ({load_ratio:.2}x)"
        ),
    ));

    let rss_end = rss_kib();
    print_report(&rows, rss_start, rss_end);
}
