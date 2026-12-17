//! Reproducible dataset generation for ReduntDB Phase 0 benchmarks (`PLAN.md` §12).
//!
//! Datasets are generated from a fixed seed with a small deterministic PRNG, so
//! every measured run uses byte-identical inputs and results can be reproduced
//! exactly. No external RNG dependency.

use redunt_core::schema::ColumnId;
use redunt_core::{Record, RecordId, Value};

/// A SplitMix64 deterministic PRNG (Steele et al. 2014).
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Seed the generator.
    pub fn new(seed: u64) -> Self {
        SplitMix64 { state: seed }
    }

    /// Next 64-bit output.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A uniform value in `[0, n)` (0 when `n == 0`).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }
}

/// The column ids the synthetic "users" workload writes to.
pub mod columns {
    use redunt_core::schema::ColumnId;

    /// `name` (String).
    pub const NAME: ColumnId = ColumnId(2);
    /// `email` (String).
    pub const EMAIL: ColumnId = ColumnId(3);
    /// `age` (Int).
    pub const AGE: ColumnId = ColumnId(4);
    /// `active` (Bool).
    pub const ACTIVE: ColumnId = ColumnId(5);
    /// `score` (Float).
    pub const SCORE: ColumnId = ColumnId(6);
    /// `created_at` (Timestamp µs).
    pub const CREATED_AT: ColumnId = ColumnId(7);
}

/// Build the field array for synthetic record `i` using `rng` for the values.
pub fn sample_fields(rng: &mut SplitMix64, i: u64) -> Vec<(ColumnId, Value)> {
    let region_names = ["ada", "grace", "linus", "barbara", "katherine", "alan"];
    let region = ["apac", "emea", "amer"];
    let name = region_names[(i as usize) % region_names.len()];
    let area = region[(rng.below(3)) as usize];
    vec![
        (columns::NAME, Value::String(name.to_string())),
        (
            columns::EMAIL,
            Value::String(format!("{name}{i}@{area}.example.com")),
        ),
        (columns::AGE, Value::Int((rng.below(80) as i64) + 18)),
        (columns::ACTIVE, Value::Bool(rng.below(2) == 0)),
        (
            columns::SCORE,
            Value::Float((rng.below(10_000) as f64) / 100.0),
        ),
        (
            columns::CREATED_AT,
            Value::Timestamp(1_767_000_000_000_000 + i as i64),
        ),
    ]
}

/// Dedicated latency statistics for the percentile passes (`methodology.md` §3).
///
/// Criterion reports a confidence interval around the **mean** and cannot emit
/// `p50`/`p95`/`p99` directly, so the percentile passes use this module instead:
/// it retains every raw per-operation sample and reports **nearest-rank**
/// percentiles, which are deterministic (no interpolation, no histogram buckets),
/// so the same inputs reproduce the same numbers byte-for-byte.
pub mod stats {
    /// A nearest-rank summary of per-operation latencies (all fields in nanoseconds).
    #[derive(Clone, Copy, Debug)]
    pub struct Latency {
        /// Number of samples.
        pub n: usize,
        /// Smallest observed latency.
        pub min: u64,
        /// Median (50th percentile); also the p50 report field.
        pub p50: u64,
        /// 90th percentile.
        pub p90: u64,
        /// 95th percentile.
        pub p95: u64,
        /// 99th percentile.
        pub p99: u64,
        /// Largest observed latency (never dropped — see `methodology.md` §3).
        pub max: u64,
        /// Arithmetic mean.
        pub mean: f64,
    }

    impl Latency {
        /// Summarize `samples` (nanoseconds). Consumes and sorts the vector.
        ///
        /// Panics on an empty sample — an empty distribution is a bug, not a value.
        pub fn from_nanos(mut samples: Vec<u64>) -> Self {
            assert!(!samples.is_empty(), "latency sample must not be empty");
            samples.sort_unstable();
            let n = samples.len();
            let sum: u128 = samples.iter().map(|&s| s as u128).sum();
            Latency {
                n,
                min: samples[0],
                p50: pct(&samples, 50.0),
                p90: pct(&samples, 90.0),
                p95: pct(&samples, 95.0),
                p99: pct(&samples, 99.0),
                max: samples[n - 1],
                mean: sum as f64 / n as f64,
            }
        }

        /// Sum of the samples, in nanoseconds (used for throughput and totals).
        pub fn total_ns(&self) -> f64 {
            self.mean * self.n as f64
        }
    }

    /// Nearest-rank percentile: the smallest sample `>= p%` of the distribution.
    ///
    /// `rank = ceil(p/100 * n)` (1-based), clamped to `[1, n]`. Deterministic and
    /// independent of how the samples were collected.
    fn pct(sorted: &[u64], p: f64) -> u64 {
        let n = sorted.len();
        let rank = ((p / 100.0) * n as f64).ceil() as usize;
        let idx = rank.saturating_sub(1).min(n - 1);
        sorted[idx]
    }

    /// Time one closure, returning `(result, elapsed_nanoseconds)`.
    pub fn time_ns<T>(f: impl FnOnce() -> T) -> (T, u64) {
        let start = std::time::Instant::now();
        let out = f();
        (out, start.elapsed().as_nanos() as u64)
    }
}

/// Config-gated benchmark tiers (`methodology.md` §2).
///
/// The default run is the **reduced** tier: small, fast datasets suitable for CI
/// and quick iteration. Full-size (heavy) runs are opt-in via the environment so
/// an ordinary `cargo bench` stays quick, while a dedicated measurement host can
/// request the larger datasets. Every harness sizes its large datasets through
/// [`tiers::pick`], so the two tiers differ in exactly one place — the input size
/// — and never in logic.
pub mod tiers {
    /// Whether the heavy (full-size) tier is enabled.
    ///
    /// True when `REDUNT_BENCH_TIER` equals `full` (case-insensitive) or
    /// `REDUNT_BENCH_FULL` is `1`.
    pub fn heavy() -> bool {
        let tier_full = std::env::var("REDUNT_BENCH_TIER")
            .map(|v| v.eq_ignore_ascii_case("full"))
            .unwrap_or(false);
        let flag = std::env::var("REDUNT_BENCH_FULL")
            .map(|v| v == "1")
            .unwrap_or(false);
        tier_full || flag
    }

    /// The reduced size by default, or `heavy_n` when the heavy tier is enabled.
    pub fn pick(reduced: usize, heavy_n: usize) -> usize {
        if heavy() {
            heavy_n
        } else {
            reduced
        }
    }
}

/// The shared percentile-pass report harness.
///
/// Every `harness = false` bench uses the same row model and table renderer so
/// runs are directly comparable and the rendering lives in one place (not
/// copy-pasted per bench). A bench builds [`Row`](report::Row)s with
/// [`lat_row`](report::lat_row) (per-op percentiles) or
/// [`batch_row`](report::batch_row) (a single timed batch), then renders them with
/// [`print_report`](report::print_report).
pub mod report {
    use crate::stats::Latency;

    /// One reported measurement.
    pub struct Row {
        /// Workload name.
        pub workload: &'static str,
        /// Engine/substrate label (e.g. `memory`, `redb`, `json`).
        pub engine: &'static str,
        /// Operation count the row covers.
        pub n: u64,
        /// Per-operation latency percentiles (`None` for a single-batch row).
        pub latency: Option<Latency>,
        /// Throughput in `unit` per second.
        pub throughput: f64,
        /// Throughput unit (e.g. `ops/s`, `rows/s`, `pages/s`).
        pub unit: &'static str,
        /// Free-form note recorded with the row.
        pub notes: String,
    }

    /// Build a row from a per-operation latency sample set; `n` is the op count.
    pub fn lat_row(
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
    pub fn batch_row(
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
    pub fn env_meta() -> String {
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
    pub fn rss_kib() -> u64 {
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

    /// Format a nanosecond value as microseconds with two decimals.
    pub fn fmt_us(ns: u64) -> String {
        format!("{:.2}", ns as f64 / 1000.0)
    }

    /// Format a throughput value (whole number, or `inf`).
    pub fn fmt_num(v: f64) -> String {
        if v.is_finite() {
            format!("{v:.0}")
        } else {
            "inf".into()
        }
    }

    /// The active tier label plus its enabling hint.
    pub fn tier_line() -> String {
        format!(
            "{} (REDUNT_BENCH_TIER=full / REDUNT_BENCH_FULL=1 enables heavy)",
            if crate::tiers::heavy() {
                "heavy"
            } else {
                "reduced"
            }
        )
    }

    /// A full percentile-pass report: banner, metadata, the measurement table,
    /// and trailing `notes:` footnotes.
    pub struct Report<'a> {
        /// Banner title (e.g. `projections — percentile pass (Exp.4)`).
        pub title: &'a str,
        /// The `env-id :` value line.
        pub env_id: &'a str,
        /// Extra labelled metadata lines printed after `env-id`.
        pub extra: Vec<(&'a str, String)>,
        /// Whether to print the tier line (only the tier-gated benches).
        pub tier: bool,
        /// The rows to render.
        pub rows: &'a [Row],
        /// Process RSS at run start, in KiB.
        pub rss_start_kib: u64,
        /// Process RSS at run end, in KiB.
        pub rss_end_kib: u64,
        /// Trailing notes (the leading `notes: ` is added here).
        pub footnotes: Vec<&'a str>,
    }

    /// Render a [`Report`] to stdout.
    pub fn print_report(r: &Report<'_>) {
        println!();
        println!("================================================================");
        println!(" {}", r.title);
        println!("================================================================");
        println!("env-id            : {}", r.env_id);
        println!(
            "commit            : {}",
            option_env!("REDUNT_COMMIT").unwrap_or("see commit hash of this run")
        );
        if r.tier {
            println!("tier              : {}", tier_line());
        }
        println!("host              : {}", env_meta());
        println!(
            "memory (VmRSS)    : start {} KiB -> end {} KiB (delta {} KiB)",
            r.rss_start_kib,
            r.rss_end_kib,
            r.rss_end_kib as i64 - r.rss_start_kib as i64
        );
        for (label, value) in &r.extra {
            println!("{label}: {value}");
        }
        println!();
        println!(
            "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} notes",
            "workload", "engine", "n", "p50_us", "p90_us", "p95_us", "p99_us", "throughput", "unit"
        );
        println!("{}", "-".repeat(150));
        for row in r.rows {
            let (p50, p90, p95, p99) = match &row.latency {
                Some(l) => (fmt_us(l.p50), fmt_us(l.p90), fmt_us(l.p95), fmt_us(l.p99)),
                None => ("-".into(), "-".into(), "-".into(), "-".into()),
            };
            println!(
                "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} {}",
                row.workload,
                row.engine,
                row.n,
                p50,
                p90,
                p95,
                p99,
                fmt_num(row.throughput),
                row.unit,
                row.notes
            );
        }
        println!("{}", "-".repeat(150));
        for f in &r.footnotes {
            println!("notes: {f}");
        }
        println!();
    }
}

/// Generate `n` deterministic records (they share one generated id sequence).
pub fn gen_records(n: usize, seed: u64) -> Vec<Record> {
    let mut rng = SplitMix64::new(seed);
    (0..n as u64)
        .map(|i| {
            // Use the deterministic PRNG to derive a stable UUIDv7-shaped id so the
            // dataset is reproducible (RecordId::new_v7 would be wall-clock based).
            let hi = rng.next_u64();
            let lo = rng.next_u64();
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&hi.to_be_bytes());
            bytes[8..].copy_from_slice(&lo.to_be_bytes());
            // Stamp the UUIDv7 version/variant bits so it is a valid v7-shaped id.
            bytes[6] = (bytes[6] & 0x0f) | 0x70;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            let id = RecordId::from_bytes(bytes);
            let fields = sample_fields(&mut rng, i);
            Record::new(id, 1, 1, fields).expect("synthetic record is well-formed")
        })
        .collect()
}
