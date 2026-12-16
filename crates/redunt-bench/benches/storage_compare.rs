//! End-to-end benchmark: record store over two substrates (ADR-001, `PLAN.md` §12.3).
//!
//! Compares the durable redb backend against the non-durable in-memory backend.
//! These are **not** equivalent durability guarantees and the results must be read
//! that way: memory is a lower bound with no fsync; redb fsyncs on every commit.

use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use redunt_bench::{sample_fields, SplitMix64};
use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_storage::{MemoryStore, RecordStore, RedbStore};
use tempfile::TempDir;

const N: usize = 1_000;
const SEED: u64 = 0x1234;

fn dataset(n: usize) -> Vec<Vec<(ColumnId, Value)>> {
    let mut rng = SplitMix64::new(SEED);
    (0..n as u64).map(|i| sample_fields(&mut rng, i)).collect()
}

fn bench_storage(c: &mut Criterion) {
    let data = dataset(N);

    let mut group = c.benchmark_group("storage");
    group.sample_size(10);
    group.throughput(Throughput::Elements(N as u64));

    // --- Batch insert (single commit) ---
    group.bench_function("memory_insert_batch", |b| {
        b.iter_batched(
            || (RecordStore::new(MemoryStore::new(), 1), data.clone()),
            |(store, data)| {
                black_box(store.insert_batch(data).expect("insert"));
            },
            BatchSize::PerIteration,
        )
    });

    group.bench_function("redb_insert_batch", |b| {
        b.iter_batched(
            || {
                let dir = TempDir::new().expect("tempdir");
                let path = dir.path().join("insert.redb");
                let store = RecordStore::new(RedbStore::create(&path).expect("create"), 1);
                (dir, store, data.clone())
            },
            |(dir, store, data)| {
                black_box(store.insert_batch(data).expect("insert"));
                dir // keep the temp dir alive until teardown
            },
            BatchSize::PerIteration,
        )
    });
    group.finish();

    // --- Point read over a pre-populated store (per-iteration state) ---
    let mut group = c.benchmark_group("storage_point_get");
    group.sample_size(10);
    group.throughput(Throughput::Elements(N as u64));

    group.bench_function("memory", |b| {
        let store = RecordStore::new(MemoryStore::new(), 1);
        let ids = store.insert_batch(data.clone()).expect("seed");
        b.iter(|| {
            for id in &ids {
                black_box(store.get(*id).expect("get"));
            }
        })
    });

    group.bench_function("redb", |b| {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("read.redb");
        let store = RecordStore::new(RedbStore::create(&path).expect("create"), 1);
        let ids = store.insert_batch(data.clone()).expect("seed");
        // Report the on-disk footprint of the seeded store.
        let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!("[storage_point_get] redb file = {bytes} bytes for {N} records");
        b.iter(|| {
            for id in &ids {
                black_box(store.get(*id).expect("get"));
            }
        });
        drop(dir);
    });

    group.finish();
}

criterion_group!(benches, bench_storage);
criterion_main!(benches);
