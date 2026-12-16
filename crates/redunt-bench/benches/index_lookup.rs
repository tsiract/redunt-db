//! Benchmark: ordered vs hash index lookups and an ordered range scan (ADR-004, §12).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use redunt_bench::SplitMix64;
use redunt_core::{RecordId, Value};
use redunt_index::{
    encode_value, hash_lookup, ordered_lookup, ordered_range, HashIndex, Index, OrderedIndex,
};
use redunt_storage::{MemoryStore, StorageEngine, WriteBatch};

const N: u64 = 10_000;
const SEED: u64 = 0x0dd;

fn deterministic_id(rng: &mut SplitMix64) -> RecordId {
    let hi = rng.next_u64();
    let lo = rng.next_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&lo.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    RecordId::from_bytes(bytes)
}

fn build() -> (MemoryStore, OrderedIndex, HashIndex, Vec<Vec<u8>>) {
    let engine = MemoryStore::new();
    let ordered = OrderedIndex::new(10);
    let hash = HashIndex::new(11);
    let mut rng = SplitMix64::new(SEED);
    let mut keys = Vec::with_capacity(N as usize);
    let mut batch = WriteBatch::new();
    for i in 0..N {
        let key = encode_value(&Value::Int(i as i64)).expect("int is indexable");
        let id = deterministic_id(&mut rng);
        ordered.put(&mut batch, &key, &id);
        hash.put(&mut batch, &key, &id);
        keys.push(key);
    }
    engine.commit(batch).expect("seed index entries");
    (engine, ordered, hash, keys)
}

fn bench_index(c: &mut Criterion) {
    let (engine, ordered, hash, keys) = build();
    let probe = keys[(N / 2) as usize].as_slice();
    println!("[index_lookup] {N} entries per index; probing the median key");

    let mut group = c.benchmark_group("index_lookup");
    group.throughput(Throughput::Elements(1));

    group.bench_function("ordered_point_lookup", |b| {
        b.iter(|| black_box(ordered_lookup(&engine, &ordered, black_box(probe)).expect("lookup")))
    });

    group.bench_function("hash_point_lookup", |b| {
        b.iter(|| black_box(hash_lookup(&engine, &hash, black_box(probe)).expect("lookup")))
    });

    group.bench_function("ordered_range_100", |b| {
        b.iter(|| black_box(ordered_range(&engine, &ordered, &keys[0], None, 100).expect("range")))
    });

    group.finish();
}

/// Index **insertion / update overhead** (Phase 0.2 §4): the per-write cost of
/// building and committing index entries into a [`MemoryStore`] — no fsync, so
/// this isolates the CPU cost of index maintenance (canonical-key building +
/// storage insert) from disk. An index entry is keyed by `(canonical key, record
/// id)`, so re-putting the same pair is an in-place overwrite: the same code path
/// serves both insert and update, and the marginal cost of adding more indexes to
/// one write is measured directly.
fn bench_index_write(c: &mut Criterion) {
    const M: u64 = 10_000;
    let engine = MemoryStore::new();
    let ordered = OrderedIndex::new(30);
    let hash = HashIndex::new(31);

    let mut rng = SplitMix64::new(SEED ^ 0x5a);
    let entries: Vec<(Vec<u8>, RecordId)> = (0..M)
        .map(|i| {
            (
                encode_value(&Value::Int(i as i64)).expect("int is indexable"),
                deterministic_id(&mut rng),
            )
        })
        .collect();

    // Four independent ordered indexes, to measure the marginal cost per index.
    let many: Vec<OrderedIndex> = (40..44).map(OrderedIndex::new).collect();

    let mut group = c.benchmark_group("index_write");

    group.throughput(Throughput::Elements(M));
    group.bench_function("ordered_put_and_commit", |b| {
        b.iter(|| {
            let mut batch = WriteBatch::new();
            for (k, id) in &entries {
                ordered.put(&mut batch, k, id);
            }
            black_box(engine.commit(batch).expect("commit"));
        })
    });
    group.bench_function("hash_put_and_commit", |b| {
        b.iter(|| {
            let mut batch = WriteBatch::new();
            for (k, id) in &entries {
                hash.put(&mut batch, k, id);
            }
            black_box(engine.commit(batch).expect("commit"));
        })
    });
    group.bench_function("ordered_delete_and_commit", |b| {
        b.iter(|| {
            let mut batch = WriteBatch::new();
            for (k, id) in &entries {
                ordered.delete(&mut batch, k, id);
            }
            black_box(engine.commit(batch).expect("commit"));
        })
    });
    group.throughput(Throughput::Elements(M * many.len() as u64));
    group.bench_function("four_ordered_indexes_put_and_commit", |b| {
        b.iter(|| {
            let mut batch = WriteBatch::new();
            for idx in &many {
                for (k, id) in &entries {
                    idx.put(&mut batch, k, id);
                }
            }
            black_box(engine.commit(batch).expect("commit"));
        })
    });

    group.finish();
}

criterion_group!(benches, bench_index, bench_index_write);
criterion_main!(benches);
