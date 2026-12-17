//! Cross-crate integration: a record version and its index entries are committed
//! in one atomic batch (ADR-004 IDX-4), and the ordered/hash indexes agree.

use redunt_core::schema::ColumnId;
use redunt_core::{Record, RecordId, Value};
use redunt_index::{hash_lookup, ordered_lookup, HashIndex, Index, IndexKey, OrderedIndex};
use redunt_storage::keyspace::record_version_key;
use redunt_storage::{MemoryStore, StorageEngine, WriteBatch};

fn value_key(name: &str) -> Vec<u8> {
    let mut k = IndexKey::new();
    k.push(&Value::String(name.into()))
        .expect("string indexable");
    k.into_bytes()
}

#[test]
fn record_and_indexes_commit_atomically() {
    let engine = MemoryStore::new();
    let ordered = OrderedIndex::new(1);
    let hash = HashIndex::new(2);

    let id = RecordId::new_v7();
    let mut record =
        Record::new(id, 1, 1, vec![(ColumnId(2), Value::String("ada".into()))]).expect("record");
    record.commit_timestamp = 42;
    let key = value_key("ada");

    // One batch: the record version AND both index entries.
    let mut batch = WriteBatch::new();
    batch.put(
        record_version_key(1, &id, record.commit_timestamp),
        record.encode(1 << 20).expect("encode"),
    );
    ordered.put(&mut batch, &key, &id);
    hash.put(&mut batch, &key, &id);
    engine.commit(batch).expect("atomic commit");

    // Both indexes resolve the same record.
    assert_eq!(
        ordered_lookup(&engine, &ordered, &key).expect("ordered"),
        vec![id]
    );
    assert_eq!(hash_lookup(&engine, &hash, &key).expect("hash"), vec![id]);

    // The record bytes are present under the MVCC version key.
    assert!(engine
        .get(&record_version_key(1, &id, 42))
        .expect("get")
        .is_some());
}

#[test]
fn deleting_an_entry_removes_it_from_both_indexes() {
    let engine = MemoryStore::new();
    let ordered = OrderedIndex::new(1);
    let hash = HashIndex::new(2);

    let id = RecordId::new_v7();
    let key = value_key("grace");
    let mut batch = WriteBatch::new();
    ordered.put(&mut batch, &key, &id);
    hash.put(&mut batch, &key, &id);
    engine.commit(batch).expect("insert");

    let mut batch = WriteBatch::new();
    ordered.delete(&mut batch, &key, &id);
    hash.delete(&mut batch, &key, &id);
    engine.commit(batch).expect("delete");

    assert!(ordered_lookup(&engine, &ordered, &key)
        .expect("ordered")
        .is_empty());
    assert!(hash_lookup(&engine, &hash, &key).expect("hash").is_empty());
}
