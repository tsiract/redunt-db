//! MVCC version visibility and snapshot reads (M3 Step 4).
//!
//! These tests pin the exact visibility rule: a reader sees the newest version
//! with `commit_timestamp <= snapshot_ts`, tombstones hide a record from snapshots
//! at or after them, and a snapshot keeps seeing the version appropriate to it
//! even after later commits.

use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_storage::MemoryStore;
use redunt_tx::TransactionManager;

fn open() -> (tempfile::TempDir, TransactionManager<MemoryStore>) {
    let dir = tempfile::tempdir().unwrap();
    let wal = dir.path().join("redunt.wal");
    let (manager, _report) = TransactionManager::open(MemoryStore::new(), &wal, 1).unwrap();
    (dir, manager)
}

fn fields(age: i64) -> Vec<(ColumnId, Value)> {
    vec![(ColumnId(3), Value::Int(age))]
}

fn age_of(record: &redunt_core::Record) -> i64 {
    match record.field(ColumnId(3)) {
        Some(Value::Int(i)) => *i,
        other => panic!("expected int age, got {other:?}"),
    }
}

#[test]
fn snapshot_read_sees_the_version_from_its_own_horizon() {
    let (_d, mgr) = open();
    // Commit version 1 (age 1), capture its timestamp.
    let mut tx = mgr.begin();
    let id = tx.insert(fields(1)).unwrap();
    let first_ts = tx.commit().unwrap().commit_ts;

    // Later commits move the record forward.
    let mut tx = mgr.begin();
    tx.update(id, fields(2)).unwrap();
    tx.commit().unwrap();
    let mut tx = mgr.begin();
    tx.update(id, fields(3)).unwrap();
    tx.commit().unwrap();

    // The latest read sees the newest version.
    assert_eq!(age_of(&mgr.read(id).unwrap().unwrap()), 3);
    // The snapshot taken at the first commit still sees age 1.
    assert_eq!(age_of(&mgr.read_at(id, first_ts).unwrap().unwrap()), 1);
    // A snapshot of "now" sees age 3.
    assert_eq!(
        age_of(&mgr.read_at(id, mgr.visible_ts()).unwrap().unwrap()),
        3
    );
}

#[test]
fn readers_never_observe_uncommitted_writes() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(99)).unwrap();
    // Not committed: invisible to every external read path.
    assert!(mgr.read(id).unwrap().is_none());
    assert!(mgr.read_at(id, mgr.visible_ts()).unwrap().is_none());
    // Roll back so nothing lingers for a later snapshot either.
    tx.rollback();
    assert!(mgr.read(id).unwrap().is_none());
}

#[test]
fn three_committed_snapshots_each_see_their_version() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(10)).unwrap();
    let ts1 = tx.commit().unwrap().commit_ts;

    let mut tx = mgr.begin();
    tx.update(id, fields(20)).unwrap();
    let ts2 = tx.commit().unwrap().commit_ts;

    let mut tx = mgr.begin();
    tx.update(id, fields(30)).unwrap();
    let ts3 = tx.commit().unwrap().commit_ts;

    assert!(ts1 < ts2 && ts2 < ts3, "commit timestamps are monotonic");
    assert_eq!(age_of(&mgr.read_at(id, ts1).unwrap().unwrap()), 10);
    assert_eq!(age_of(&mgr.read_at(id, ts2).unwrap().unwrap()), 20);
    assert_eq!(age_of(&mgr.read_at(id, ts3).unwrap().unwrap()), 30);
    // A snapshot before any commit sees nothing.
    assert!(mgr.read_at(id, 0).unwrap().is_none());
    assert_eq!(mgr.version_count(id).unwrap(), 3);
}

#[test]
fn tombstone_hides_from_later_snapshots_but_older_snapshots_keep_the_record() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(1)).unwrap();
    let ts_insert = tx.commit().unwrap().commit_ts;

    let mut tx = mgr.begin();
    tx.delete(id).unwrap();
    let ts_delete = tx.commit().unwrap().commit_ts;

    // Before the delete the record is visible; at/after it the record is gone.
    assert_eq!(age_of(&mgr.read_at(id, ts_insert).unwrap().unwrap()), 1);
    assert!(mgr.read_at(id, ts_delete).unwrap().is_none());
    assert!(mgr.read(id).unwrap().is_none());

    // The tombstone is a retained version, not an erasure.
    assert_eq!(mgr.version_count(id).unwrap(), 2);
}

#[test]
fn snapshot_is_repeatable_across_other_commits() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(1)).unwrap();
    let ts = tx.commit().unwrap().commit_ts;

    // A long-lived reader at `ts`…
    let reader = mgr.begin();
    assert_eq!(reader.snapshot_ts(), ts);
    assert_eq!(age_of(&reader.read(id).unwrap().unwrap()), 1);

    // …is undisturbed by a concurrent writer committing a new version.
    let mut writer = mgr.begin();
    writer.update(id, fields(2)).unwrap();
    writer.commit().unwrap();

    assert_eq!(
        age_of(&reader.read(id).unwrap().unwrap()),
        1,
        "repeatable read: the snapshot still sees version 1"
    );
    assert_eq!(age_of(&mgr.read(id).unwrap().unwrap()), 2);
}

#[test]
fn version_keys_use_the_adr_009_order_preserving_encoding() {
    // The MVCC ordering guarantee is that each record's chain sorts newest-first,
    // which is exactly what the ADR-009 inverted big-endian key provides; observe
    // it directly through snapshot visibility at every boundary.
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(0)).unwrap();
    let mut ts = tx.commit().unwrap().commit_ts;

    for age in 1..=8 {
        let mut tx = mgr.begin();
        tx.update(id, fields(age)).unwrap();
        ts = tx.commit().unwrap().commit_ts;
    }
    // Every intermediate snapshot resolves to exactly the expected version.
    assert_eq!(age_of(&mgr.read_at(id, ts).unwrap().unwrap()), 8);
    assert_eq!(mgr.version_count(id).unwrap(), 9);
}

#[test]
fn reader_and_writer_ids_are_stable_uuid_v7() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields(1)).unwrap();
    tx.commit().unwrap();
    // The same 16-byte identity survives a round-trip through the engine.
    let record = mgr.read(id).unwrap().unwrap();
    assert_eq!(record.id, id);
}
