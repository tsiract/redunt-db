//! Optimistic concurrency control and concurrent access (M3 Step 5).
//!
//! The isolation model is first-committer-wins snapshot isolation: a transaction's
//! commit is rejected iff a record it wrote gained a newer committed version after
//! the transaction's snapshot. These tests pin that rule and exercise it from
//! several threads.

use std::sync::Arc;
use std::thread;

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
fn write_write_conflict_is_rejected_deterministically() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let id = seed.insert(fields(1)).unwrap();
    seed.commit().unwrap();

    // Two transactions read the same snapshot and both target `id`.
    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    assert_eq!(t1.snapshot_ts(), t2.snapshot_ts());
    t1.update(id, fields(10)).unwrap();
    t2.update(id, fields(20)).unwrap();

    // The first committer wins…
    t1.commit().unwrap();
    // …and the second is rejected with a typed conflict, never a silent overwrite.
    let err = t2.commit().unwrap_err();
    assert!(matches!(err, TxError::Conflict { .. }), "got {err:?}");

    assert_eq!(age_of(&mgr.read(id).unwrap().unwrap()), 10);
    assert_eq!(
        mgr.version_count(id).unwrap(),
        2,
        "only the winning update is appended"
    );
}

#[test]
fn conflict_is_per_record_not_global() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let x = seed.insert(fields(1)).unwrap();
    let y = seed.insert(fields(2)).unwrap();
    seed.commit().unwrap();

    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    t1.update(x, fields(10)).unwrap();
    t2.update(y, fields(20)).unwrap();

    // Disjoint write sets never conflict.
    t1.commit().unwrap();
    t2.commit().unwrap();
    assert_eq!(age_of(&mgr.read(x).unwrap().unwrap()), 10);
    assert_eq!(age_of(&mgr.read(y).unwrap().unwrap()), 20);
}

#[test]
fn insert_conflicts_are_isolated_to_the_written_key() {
    let (_d, mgr) = open();
    let a = RecordId::new_v7();
    let b = RecordId::new_v7();

    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    t1.insert_with_id(a, fields(1)).unwrap();
    t2.insert_with_id(b, fields(2)).unwrap();
    t1.commit().unwrap();
    t2.commit().unwrap();

    assert!(mgr.read(a).unwrap().is_some());
    assert!(mgr.read(b).unwrap().is_some());
}

#[test]
fn aborting_transaction_leaves_no_partial_changes_under_conflict() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let a = seed.insert(fields(1)).unwrap();
    let b = seed.insert(fields(2)).unwrap();
    seed.commit().unwrap();

    // t_loser opens first (its snapshot predates the winner's commit), then the
    // winner commits a change to `a`. t_loser then writes both `a` and `b`.
    let mut loser = mgr.begin();
    let mut winner = mgr.begin();
    winner.update(a, fields(10)).unwrap();
    winner.commit().unwrap();

    loser.update(a, fields(99)).unwrap();
    loser.update(b, fields(99)).unwrap();
    assert!(matches!(loser.commit(), Err(TxError::Conflict { .. })));

    // Neither of the loser's writes — including the non-conflicting one to `b` —
    // is visible: the transaction is atomic.
    assert_eq!(age_of(&mgr.read(a).unwrap().unwrap()), 10);
    assert_eq!(age_of(&mgr.read(b).unwrap().unwrap()), 2);
}

#[test]
fn a_conflicted_transaction_can_retry_from_a_fresh_snapshot() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let id = seed.insert(fields(1)).unwrap();
    seed.commit().unwrap();

    let mut t1 = mgr.begin();
    let mut t2 = mgr.begin();
    t1.update(id, fields(10)).unwrap();
    t2.update(id, fields(20)).unwrap();
    t1.commit().unwrap();
    assert!(t2.commit().is_err(), "first attempt conflicts");

    // Retrying with a new transaction sees the winner's version and succeeds
    // exactly once (no double-apply).
    let mut retry = mgr.begin();
    assert_eq!(age_of(&retry.read(id).unwrap().unwrap()), 10);
    retry.update(id, fields(20)).unwrap();
    retry.commit().unwrap();
    assert_eq!(age_of(&mgr.read(id).unwrap().unwrap()), 20);
    assert_eq!(mgr.version_count(id).unwrap(), 3);
}

#[test]
fn concurrent_writers_to_disjoint_records_all_succeed() {
    let (_d, mgr) = open();
    let mgr = Arc::new(mgr);
    let threads = 8;
    let per_thread = 25;

    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let m = Arc::clone(&mgr);
            thread::spawn(move || {
                let mut committed = 0;
                for i in 0..per_thread {
                    let mut tx = m.begin();
                    tx.insert(fields((t * 1000 + i) as i64)).unwrap();
                    tx.commit().unwrap();
                    committed += 1;
                }
                committed
            })
        })
        .collect();

    let total: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total, threads * per_thread);
}

#[test]
fn conflicting_threads_leave_exactly_one_winner() {
    let (_d, mgr) = open();
    let mut seed = mgr.begin();
    let id = seed.insert(fields(0)).unwrap();
    seed.commit().unwrap();
    let mgr = Arc::new(mgr);

    let threads = 8;
    let barrier = Arc::new(std::sync::Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let m = Arc::clone(&mgr);
            let bar = Arc::clone(&barrier);
            thread::spawn(move || {
                // All threads attempt to update the same record from a snapshot
                // taken before any of them commit.
                let mut tx = m.begin();
                tx.update(id, fields(t as i64 + 1)).unwrap();
                bar.wait();
                tx.commit().is_ok()
            })
        })
        .collect();

    let winners = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|committed| *committed)
        .count();
    assert_eq!(winners, 1, "exactly one conflicting writer may commit");
    assert_eq!(
        mgr.version_count(id).unwrap(),
        2,
        "seed + the single winning update"
    );
}

#[test]
fn readers_see_only_consistent_committed_values_during_concurrent_writes() {
    let (_d, mgr) = open();
    let mgr = Arc::new(mgr);
    let count = 200i64;
    let ids: Vec<RecordId> = (0..count)
        .map(|i| {
            let mut bytes = [0u8; 16];
            bytes[8..].copy_from_slice(&(i as u64).to_be_bytes());
            RecordId::from_bytes(bytes)
        })
        .collect();

    // One writer commits each id exactly once, carrying its value as the age.
    let writer = {
        let m = Arc::clone(&mgr);
        let ids = ids.clone();
        thread::spawn(move || {
            for (i, id) in ids.iter().enumerate() {
                let mut tx = m.begin();
                tx.insert_with_id(*id, fields(i as i64)).unwrap();
                tx.commit().unwrap();
            }
        })
    };

    // Readers repeatedly snapshot and read: a record is either absent (not yet
    // committed) or exactly the value its writer committed — never a torn value.
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let m = Arc::clone(&mgr);
            let ids = ids.clone();
            thread::spawn(move || {
                for _ in 0..2000 {
                    let snap = m.visible_ts();
                    for (i, id) in ids.iter().enumerate() {
                        if let Some(record) = m.read_at(*id, snap).unwrap() {
                            assert_eq!(age_of(&record), i as i64);
                        }
                    }
                }
            })
        })
        .collect();

    writer.join().unwrap();
    for reader in readers {
        reader.join().unwrap();
    }
    assert!(mgr.visible_ts() > 0);
}
