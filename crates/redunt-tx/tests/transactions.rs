//! Transaction API and atomicity (M3 Step 3).
//!
//! Every assertion here exercises the public `TransactionManager`/`Transaction`
//! surface — no internal hooks — so it documents the contract a caller relies on.

use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_storage::MemoryStore;
use redunt_tx::{TransactionManager, TxError};

fn open() -> (tempfile::TempDir, TransactionManager<MemoryStore>) {
    let dir = tempfile::tempdir().unwrap();
    let wal = dir.path().join("redunt.wal");
    let (manager, _report) = TransactionManager::open(MemoryStore::new(), &wal, 1).unwrap();
    (dir, manager)
}

fn open_with(max_record_bytes: usize) -> (tempfile::TempDir, TransactionManager<MemoryStore>) {
    let dir = tempfile::tempdir().unwrap();
    let wal = dir.path().join("redunt.wal");
    let (manager, _report) = TransactionManager::open(MemoryStore::new(), &wal, 1).unwrap();
    (dir, manager.with_max_record_bytes(max_record_bytes))
}

fn fields(name: &str, age: i64) -> Vec<(ColumnId, Value)> {
    vec![
        (ColumnId(2), Value::String(name.into())),
        (ColumnId(3), Value::Int(age)),
    ]
}

fn name_of(record: &redunt_core::Record) -> String {
    match record.field(ColumnId(2)) {
        Some(Value::String(s)) => s.clone(),
        other => panic!("expected a string name, got {other:?}"),
    }
}

#[test]
fn insert_commit_read_roundtrip() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("Ada", 36)).unwrap();
    assert_eq!(tx.write_count(), 1);
    let outcome = tx.commit().unwrap();
    assert_eq!(outcome.records_written, 1);

    let record = mgr.read(id).unwrap().unwrap();
    assert_eq!(name_of(&record), "Ada");
    assert_eq!(record.record_version, 1);
    assert_eq!(record.commit_timestamp, outcome.commit_ts);
}

#[test]
fn multi_record_transaction_is_atomic_and_visible_together() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let a = tx.insert(fields("A", 1)).unwrap();
    let b = tx.insert(fields("B", 2)).unwrap();
    let c = tx.insert(fields("C", 3)).unwrap();
    assert_eq!(tx.write_count(), 3);
    let outcome = tx.commit().unwrap();
    assert_eq!(outcome.records_written, 3);

    // All three share one commit timestamp: one atomic unit.
    for id in [a, b, c] {
        let record = mgr.read(id).unwrap().unwrap();
        assert_eq!(record.commit_timestamp, outcome.commit_ts);
    }
}

#[test]
fn rollback_exposes_no_changes_and_does_not_advance_visibility() {
    let (_d, mgr) = open();
    let before = mgr.visible_ts();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("Ghost", 0)).unwrap();
    assert!(
        tx.read(id).unwrap().is_some(),
        "read-your-writes before abort"
    );
    tx.rollback();

    assert!(
        mgr.read(id).unwrap().is_none(),
        "aborted insert must vanish"
    );
    assert_eq!(
        mgr.visible_ts(),
        before,
        "abort must not advance the horizon"
    );
}

#[test]
fn mixed_insert_update_delete_in_one_transaction() {
    let (_d, mgr) = open();
    // Seed A and B.
    let mut seed = mgr.begin();
    let a = seed.insert(fields("A", 1)).unwrap();
    let b = seed.insert(fields("B", 2)).unwrap();
    seed.commit().unwrap();

    // One transaction updates A, deletes B, and inserts C.
    let mut tx = mgr.begin();
    tx.update(a, fields("A2", 11)).unwrap();
    tx.delete(b).unwrap();
    let c = tx.insert(fields("C", 3)).unwrap();
    tx.commit().unwrap();

    assert_eq!(name_of(&mgr.read(a).unwrap().unwrap()), "A2");
    assert!(mgr.read(b).unwrap().is_none(), "deleted record is hidden");
    assert_eq!(name_of(&mgr.read(c).unwrap().unwrap()), "C");
}

#[test]
fn read_your_writes_visible_only_inside_the_transaction() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("Solo", 7)).unwrap();
    // Inside the transaction the record is visible…
    assert_eq!(name_of(&tx.read(id).unwrap().unwrap()), "Solo");
    // …but not through a fresh manager read before the commit.
    assert!(mgr.read(id).unwrap().is_none());
}

#[test]
fn update_missing_record_is_not_found() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let missing = RecordId::new_v7();
    assert!(matches!(
        tx.update(missing, fields("x", 1)),
        Err(TxError::NotFound { .. })
    ));
}

#[test]
fn delete_missing_record_is_not_found() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    assert!(matches!(
        tx.delete(RecordId::new_v7()),
        Err(TxError::NotFound { .. })
    ));
}

#[test]
fn duplicate_insert_in_same_transaction_is_defined_error() {
    let (_d, mgr) = open();
    let id = RecordId::new_v7();
    let mut tx = mgr.begin();
    tx.insert_with_id(id, fields("first", 1)).unwrap();
    assert!(matches!(
        tx.insert_with_id(id, fields("second", 2)),
        Err(TxError::AlreadyExists { .. })
    ));
}

#[test]
fn insert_over_a_live_record_is_already_exists() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("live", 1)).unwrap();
    tx.commit().unwrap();

    let mut tx = mgr.begin();
    assert!(matches!(
        tx.insert_with_id(id, fields("again", 2)),
        Err(TxError::AlreadyExists { .. })
    ));
}

#[test]
fn update_then_update_coalesces_and_advances_version_once_per_write() {
    let (_d, mgr) = open();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("v1", 1)).unwrap();
    tx.commit().unwrap();

    let mut tx = mgr.begin();
    tx.update(id, fields("v2", 2)).unwrap();
    tx.update(id, fields("v3", 3)).unwrap();
    tx.commit().unwrap();

    let record = mgr.read(id).unwrap().unwrap();
    assert_eq!(name_of(&record), "v3", "the last write in the tx wins");
    // v1 (insert) then v3 (coalesced update) → two committed versions.
    assert_eq!(mgr.version_count(id).unwrap(), 2);
}

#[test]
fn failed_commit_is_not_reported_successful_and_leaves_nothing() {
    // A 1-byte ceiling makes every record encode fail at commit-materialisation.
    let (_d, mgr) = open_with(1);
    let before = mgr.visible_ts();
    let mut tx = mgr.begin();
    let id = tx.insert(fields("too big", 1)).unwrap();
    let result = tx.commit();
    assert!(
        matches!(
            result,
            Err(TxError::Core(redunt_core::Error::RecordTooLarge { .. }))
        ),
        "an unsatisfiable commit must fail, got {result:?}"
    );
    assert!(
        mgr.read(id).unwrap().is_none(),
        "no partial change is visible"
    );
    assert_eq!(mgr.visible_ts(), before, "a failed commit advances nothing");
}

#[test]
fn read_only_transaction_commits_without_writing() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let id = seed.insert(fields("Ada", 36)).unwrap();
    seed.commit().unwrap();

    let tx = mgr.begin();
    assert_eq!(name_of(&tx.read(id).unwrap().unwrap()), "Ada");
    assert!(tx.is_empty());
    let outcome = tx.commit().unwrap();
    assert_eq!(outcome.records_written, 0);
}

#[test]
fn delete_then_read_within_transaction_is_none() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let id = seed.insert(fields("Doomed", 1)).unwrap();
    seed.commit().unwrap();

    let mut tx = mgr.begin();
    tx.delete(id).unwrap();
    assert!(tx.read(id).unwrap().is_none(), "read-your-delete is None");
}

#[test]
fn reinsert_after_delete_advances_the_version_lineage() {
    let (_d, mgr) = open();
    let id = RecordId::new_v7();
    let mut tx = mgr.begin();
    tx.insert_with_id(id, fields("born", 1)).unwrap();
    tx.commit().unwrap();

    let mut tx = mgr.begin();
    tx.delete(id).unwrap();
    tx.commit().unwrap();

    let mut tx = mgr.begin();
    tx.insert_with_id(id, fields("reborn", 2)).unwrap();
    tx.commit().unwrap();

    let record = mgr.read(id).unwrap().unwrap();
    assert_eq!(name_of(&record), "reborn");
    assert_eq!(
        record.record_version, 3,
        "insert(1) → tombstone(2) → insert(3)"
    );
}
