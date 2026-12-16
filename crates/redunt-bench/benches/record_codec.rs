//! Microbenchmark: record-format v1 encode/decode (ADR-003, `PLAN.md` §12.2).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use redunt_bench::gen_records;
use redunt_core::Record;

const N: usize = 1_000;
const SEED: u64 = 0x5eed;

fn bench_record_codec(c: &mut Criterion) {
    let records = gen_records(N, SEED);
    let encoded: Vec<Vec<u8>> = records
        .iter()
        .map(|r| r.encode(1 << 20).expect("record fits inline limit"))
        .collect();

    let mean = encoded.iter().map(|v| v.len()).sum::<usize>() / encoded.len();
    println!("[record_codec] mean encoded size = {mean} bytes over {N} records");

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
