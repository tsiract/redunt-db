//! Integration test: the durable redb backend survives a process-style reopen.

use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_storage::{RecordStore, RedbStore};
use tempfile::TempDir;

#[test]
fn redb_persists_inserts_and_updates_across_reopen() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("durable.redb");

    let id = {
        let store = RecordStore::new(RedbStore::create(&path).expect("create"), 1);
        let id = store
            .insert(vec![(ColumnId(2), Value::String("ada".into()))])
            .expect("insert");
        store
            .update(id, vec![(ColumnId(2), Value::String("grace".into()))])
            .expect("update");
        id
    };

    // Reopen the same file with a fresh store instance.
    let reopened = RecordStore::new(RedbStore::open(&path).expect("open"), 1);
    let got = reopened.get(id).expect("get").expect("record present");
    assert_eq!(got.field(ColumnId(2)), Some(&Value::String("grace".into())));
    assert_eq!(got.record_version, 2, "both versions persisted");
    assert_eq!(reopened.version_count(id).expect("versions"), 2);

    // Inserting a new record after reopen still works.
    let id2 = reopened
        .insert(vec![(ColumnId(2), Value::String("linus".into()))])
        .expect("insert after reopen");
    assert!(reopened.get(id2).expect("get").is_some());
}

#[test]
fn redb_stats_reports_entries_and_bytes() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("stats.redb");
    let store = RecordStore::new(RedbStore::create(&path).expect("create"), 1);
    store
        .insert_batch(vec![
            vec![(ColumnId(2), Value::Int(1))],
            vec![(ColumnId(2), Value::Int(2))],
        ])
        .expect("insert");
    let stats = store.stats().expect("stats");
    assert_eq!(stats.entries, Some(2));
    assert!(stats.bytes.unwrap_or(0) > 0);
}
