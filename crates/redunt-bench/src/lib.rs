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
