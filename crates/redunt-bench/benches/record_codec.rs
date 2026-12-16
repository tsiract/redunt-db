//! Microbenchmark: record-format v1 encode/decode (ADR-003, `PLAN.md` §12.2).
//!
//! Two passes run here:
//!
//! 1. **Criterion** — mean estimate with a 95% confidence interval, plus its own
//!    Tukey-fence *outlier* classification.
//! 2. **Deterministic percentiles** — Criterion cannot emit `p50`/`p95`/`p99`
//!    directly, so this pass keeps every per-record sample and reports nearest-rank
//!    percentiles (`redunt_bench::stats`). It also lets the decode **tail** be
//!    quantified reproducibly: Criterion's outlier *rate* swings run-to-run on this
//!    shared, un-pinnable guest (see `results.md`), so the absolute percentiles are
//!    the trustworthy signal.
//!
//! Caveat: each per-record sample includes one `Instant::now()`/`elapsed()` pair
//! (tens of nanoseconds). That is negligible against decode's ~266 ns/record but a
//! noticeable fraction of encode's ~70 ns/record, so the encode percentiles are the
//! coarser of the two and are reported with that caveat.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use redunt_bench::gen_records;
use redunt_bench::stats::{time_ns, Latency};
use redunt_core::Record;

const N: usize = 1_000;
const SEED: u64 = 0x5eed;
/// Repetitions for the deterministic percentile pass (`N * REPS` samples per op).
const REPS: usize = 200;

fn print_latency(what: &str, l: &Latency) {
    println!(
        "[record_codec] {what:<7} n={} p50={:.1}ns p90={:.1}ns p95={:.1}ns p99={:.1}ns max={:.1}ns mean={:.1}ns",
        l.n,
        l.p50 as f64,
        l.p90 as f64,
        l.p95 as f64,
        l.p99 as f64,
        l.max as f64,
        l.mean,
    );
}

/// Deterministic nearest-rank percentile pass over per-record samples.
fn percentile_pass(records: &[Record], encoded: &[Vec<u8>]) {
    let mut enc: Vec<u64> = Vec::with_capacity(records.len() * REPS);
    let mut dec: Vec<u64> = Vec::with_capacity(records.len() * REPS);
    for _ in 0..REPS {
        for r in records {
            let (out, ns) = time_ns(|| black_box(r.encode(1 << 20).expect("fits")));
            enc.push(ns);
            black_box(out);
        }
        for bytes in encoded {
            let (out, ns) = time_ns(|| black_box(Record::decode(bytes).expect("valid")));
            dec.push(ns);
            black_box(out);
        }
    }
    print_latency("encode", &Latency::from_nanos(enc));
    print_latency("decode", &Latency::from_nanos(dec));
}

fn bench_record_codec(c: &mut Criterion) {
    let records = gen_records(N, SEED);
    let encoded: Vec<Vec<u8>> = records
        .iter()
        .map(|r| r.encode(1 << 20).expect("record fits inline limit"))
        .collect();

    let mean = encoded.iter().map(|v| v.len()).sum::<usize>() / encoded.len();
    println!("[record_codec] mean encoded size = {mean} bytes over {N} records");

    percentile_pass(&records, &encoded);

    let mut group = c.benchmark_group("record_codec");
    group.throughput(Throughput::Elements(N as u64));

    group.bench_function("encode", |b| {
        b.iter(|| {
            for r in &records {
                black_box(r.encode(1 << 20).expect("fits"));
            }
        })
    });

    group.bench_function("decode", |b| {
        b.iter(|| {
            for bytes in &encoded {
                black_box(Record::decode(bytes).expect("valid"));
            }
        })
    });

    group.finish();
}

criterion_group!(benches, bench_record_codec);
criterion_main!(benches);
