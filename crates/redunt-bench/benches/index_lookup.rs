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

criterion_group!(benches, bench_index);
criterion_main!(benches);
