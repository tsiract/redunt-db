//! Integration tests for the M5 query kernel: keyset-pagination invariants
//! (Exp.5 R3) and the query-backed-field resolution path (QE-2 / Exp.5).

use proptest::prelude::*;

use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::{Record, RecordId, Value};
use redunt_index::{Index, IndexKey, OrderedIndex};
use redunt_query::{
    plan, IndexDescriptor, MimicResolver, Plan, Predicate, QueryBackedField, QueryLimits,
    QuerySpec, SortKey,
};
use redunt_storage::{MemoryStore, RecordStore, StorageEngine, WriteBatch};

/// Insert one row into `table`, maintaining an ordered index over `index_column`.
fn insert(
    store: &MemoryStore,
    table: u64,
    index_id: u64,
    index_column: ColumnId,
    value: i64,
) -> RecordId {
    let rs = RecordStore::new(store, table);
    let rec = rs.insert(vec![(index_column, Value::Int(value))]).unwrap();
    let mut batch = WriteBatch::new();
    let oi = OrderedIndex::new(index_id);
    let mut key = IndexKey::new();
    key.push(&Value::Int(value)).unwrap();
    oi.put(&mut batch, key.as_bytes(), &rec);
    store.commit(batch).unwrap();
    rec
}

/// Faithful reference implementation of the requested order: sort by the column
/// ascending, breaking ties on the record id ascending.
fn expected_order(mut rows: Vec<(i64, RecordId)>) -> Vec<(i64, RecordId)> {
    rows.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.as_bytes().cmp(b.1.as_bytes()))
    });
    rows
}

proptest! {
    /// Paginating the whole result set with keyset cursors must visit every row
    /// exactly once, in the requested order, for any page size and key multiset —
    /// including duplicate sort keys (the id tie-break must keep the order total).
    #[test]
    fn keyset_pagination_is_a_stable_bijection(
        values in prop::collection::vec(-50i64..50, 0..40),
        page_size in 1usize..=7,
    ) {
        let store = MemoryStore::new();
        let mut inserted = Vec::new();
        for v in &values {
            let id = insert(&store, 1, 7, ColumnId(2), *v);
            inserted.push((*v, id));
        }

        let mut spec = QuerySpec::new(1);
        spec.sort = vec![SortKey::asc(ColumnId(2))];
        spec.limit = Some(page_size);
        let exec = redunt_query::Executor::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(7, vec![ColumnId(2)])],
        );

        let mut seen = Vec::new();
        loop {
            let page = exec.execute(&spec).unwrap();
            prop_assert!(page.rows.len() <= page_size);
            for r in &page.rows {
                let v = match r.values.iter().find(|(c, _)| *c == ColumnId(2)).unwrap().1 {
                    Value::Int(i) => i,
                    ref other => panic!("expected int, got {other:?}"),
                };
                seen.push((v, r.id));
            }
            match page.next_cursor {
                Some(c) => spec.cursor = Some(c),
                None => break,
            }
        }

        prop_assert_eq!(seen, expected_order(inserted));
    }
}

#[test]
fn hot_parent_pages_have_bounded_size_and_full_coverage() {
    // Exp.5 shape: one hot parent with a large child collection served by an
    // index on (parent, id). Every page must stay O(page), independent of fan-out.
    let store = MemoryStore::new();
    let parent = RecordId::new_v7();
    const CHILDREN: i64 = 2_000;
    const PAGE: usize = 100;

    let items_table = 20u64;
    let idx = 300u64;
    for seq in 0..CHILDREN {
        let rs = RecordStore::new(&store, items_table);
        let rec = rs
            .insert(vec![
                (ColumnId(2), Value::Uuid(parent.to_uuid())),
                (ColumnId(3), Value::Int(seq)),
            ])
            .unwrap();
        let mut batch = WriteBatch::new();
        let oi = OrderedIndex::new(idx);
        let mut key = IndexKey::new();
        key.push(&Value::Uuid(parent.to_uuid())).unwrap();
        oi.put(&mut batch, key.as_bytes(), &rec);
        store.commit(batch).unwrap();
    }

    let parent_rec = Record::new(parent, 1, 1, vec![]).unwrap();
    let field = QueryBackedField::new("all_items", items_table, ColumnId(2));
    let resolver = MimicResolver::with_indexes(
        &store,
        vec![IndexDescriptor::ordered(idx, vec![ColumnId(2)])],
    );

    let mut count = 0i64;
    let mut cursor = None;
    loop {
        let page = resolver
            .resolve(&field, &parent_rec, PAGE, cursor, None)
            .unwrap();
        assert!(page.rows.len() <= PAGE, "page grew beyond its bound");
        count += page.rows.len() as i64;
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(count, CHILDREN, "every child returned exactly once");
}

#[test]
fn unindexed_resolution_falls_back_to_scan_but_stays_correct() {
    // Exp.5 R4: without the declared index the planner chooses a scan; the result
    // is still correct, only slower (documented).
    let store = MemoryStore::new();
    let parent = RecordId::new_v7();
    let mut ids = Vec::new();
    for seq in 0..5 {
        let rs = RecordStore::new(&store, 20);
        ids.push(
            rs.insert(vec![
                (ColumnId(2), Value::Uuid(parent.to_uuid())),
                (ColumnId(3), Value::Int(seq)),
            ])
            .unwrap(),
        );
    }
    let spec = QuerySpec {
        table_id: 20,
        predicate: Some(Predicate::Eq(ColumnId(2), Value::Uuid(parent.to_uuid()))),
        sort: vec![SortKey::asc(ID_COLUMN)],
        columns: None,
        limit: Some(100),
        cursor: None,
        snapshot_ts: None,
        limits: QueryLimits::default(),
    };
    assert_eq!(plan(&spec, &[]), Plan::FullScan);

    let resolver = MimicResolver::new(&store);
    let field = QueryBackedField::new("all_items", 20, ColumnId(2));
    let parent_rec = Record::new(parent, 1, 1, vec![]).unwrap();
    let page = resolver
        .resolve(&field, &parent_rec, 100, None, None)
        .unwrap();
    assert_eq!(page.rows.len(), 5);
    let mut got: Vec<RecordId> = page.rows.iter().map(|r| r.id).collect();
    got.sort();
    ids.sort();
    assert_eq!(got, ids);
}
