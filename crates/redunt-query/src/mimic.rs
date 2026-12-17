//! On-demand resolution of query-backed (`QUERY MIMIC`) fields (`query-execution.md`
//! QE-2 / §3.1; Exp.5).
//!
//! A query-backed field stores a **compiled query definition** in catalog metadata —
//! never the child rows and never pointers to them. Resolving the field rewrites it
//! into an ordinary [`QuerySpec`] against the child (source) table, filtered by the
//! parent's id, and runs it through the same [`Executor`] used for every other read.
//! This keeps the parent record a constant size regardless of fan-out and makes the
//! field filterable, sortable, paginated, keyset-cursored, limited, and
//! snapshot-aware for free (`PLAN.md` §5.3D).
//!
//! The field is deliberately exposed through this **dedicated query API** rather
//! than pretending to be an ordinary column (`query-execution.md` §3): callers are
//! told the value is a paginated sub-query, not a materialized array.

use redunt_core::codec::write_uvarint;
use redunt_core::record::Record;
use redunt_core::schema::{ColumnId, ID_COLUMN};
use redunt_core::Value;
use redunt_storage::StorageEngine;

use crate::error::Result;
use crate::exec::Executor;
use crate::plan::IndexDescriptor;
use crate::predicate::{Predicate, SortKey};
use crate::{QueryLimits, QueryPage, QuerySpec};

/// A compiled `QUERY MIMIC` definition: a child table, the child column that
/// references the parent, and the read shape to apply when resolving.
///
/// This struct is **metadata only** — it holds no child records, no ids, and no
/// pointers (Exp.5 R1). [`QueryBackedField::catalog_bytes`] is the deterministic,
/// bounded serialization a catalog would persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryBackedField {
    /// The field name (e.g. `all_items`).
    pub name: String,
    /// The child/source table the field reads from.
    pub source_table: u64,
    /// The child column that equals the parent's id.
    pub parent_column: ColumnId,
    /// The order the resolved sub-query yields (defaults to id order).
    pub sort: Vec<SortKey>,
    /// The output columns of the sub-query (`None` = all child columns).
    pub columns: Option<Vec<ColumnId>>,
    /// The resource ceilings applied to every resolution.
    pub limits: QueryLimits,
}

impl QueryBackedField {
    /// A definition reading `source_table` where `parent_column` matches the parent.
    pub fn new(name: impl Into<String>, source_table: u64, parent_column: ColumnId) -> Self {
        QueryBackedField {
            name: name.into(),
            source_table,
            parent_column,
            sort: Vec::new(),
            columns: None,
            limits: QueryLimits::default(),
        }
    }

    /// The deterministic catalog encoding of this definition.
    ///
    /// Its length depends only on the field name and the number of sort/projection
    /// columns — **never** on how many children exist — which is the R1 invariant
    /// Exp.5 checks.
    pub fn catalog_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_uvarint(&mut out, self.name.len() as u64);
        out.extend_from_slice(self.name.as_bytes());
        write_uvarint(&mut out, self.source_table);
        out.extend_from_slice(&self.parent_column.0.to_be_bytes());
        write_uvarint(&mut out, self.sort.len() as u64);
        for k in &self.sort {
            out.extend_from_slice(&k.column.0.to_be_bytes());
            out.push(matches!(k.direction, crate::Direction::Desc) as u8);
        }
        match &self.columns {
            None => out.push(0),
            Some(cols) => {
                out.push(1);
                write_uvarint(&mut out, cols.len() as u64);
                for c in cols {
                    out.extend_from_slice(&c.0.to_be_bytes());
                }
            }
        }
        out.extend_from_slice(&(self.limits.max_page_size as u64).to_be_bytes());
        out.extend_from_slice(&(self.limits.max_rows_scanned as u64).to_be_bytes());
        out.extend_from_slice(&(self.limits.max_groups as u64).to_be_bytes());
        out
    }
}

/// Resolves [`QueryBackedField`]s into paginated source-table queries.
pub struct MimicResolver<'a, S: StorageEngine> {
    engine: &'a S,
    indexes: Vec<IndexDescriptor>,
}

impl<'a, S: StorageEngine> MimicResolver<'a, S> {
    /// A resolver with no declared source indexes (every resolution is a scan).
    pub fn new(engine: &'a S) -> Self {
        MimicResolver {
            engine,
            indexes: Vec::new(),
        }
    }

    /// A resolver that may use the given source indexes (e.g.
    /// `idx_order_items_order_id_id` declared as an ordered index over the parent
    /// column, with the record id supplied by the entry trailer).
    pub fn with_indexes(engine: &'a S, indexes: Vec<IndexDescriptor>) -> Self {
        MimicResolver { engine, indexes }
    }

    /// Resolve `field` for one parent, returning a page of its children.
    ///
    /// `page_size` is the requested page (clamped to the field's ceiling); `cursor`
    /// resumes a previous page; `snapshot_ts` pins the reads so successive pages are
    /// mutually consistent (the cursor carries the pin thereafter).
    pub fn resolve(
        &self,
        field: &QueryBackedField,
        parent: &Record,
        page_size: usize,
        cursor: Option<Vec<u8>>,
        snapshot_ts: Option<u64>,
    ) -> Result<QueryPage> {
        let sort = if field.sort.is_empty() {
            vec![SortKey::asc(ID_COLUMN)]
        } else {
            field.sort.clone()
        };
        let spec = QuerySpec {
            table_id: field.source_table,
            predicate: Some(Predicate::Eq(
                field.parent_column,
                Value::Uuid(parent.id.to_uuid()),
            )),
            sort,
            columns: field.columns.clone(),
            limit: Some(page_size),
            cursor,
            snapshot_ts,
            limits: field.limits,
        };
        Executor::with_indexes(self.engine, self.indexes.clone()).execute(&spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::{RecordId, Value};
    use redunt_index::{Index, IndexKey, OrderedIndex};
    use redunt_storage::{MemoryStore, RecordStore, WriteBatch};

    const ITEMS: u64 = 20;
    const IDX: u64 = 200;

    fn insert_child(store: &MemoryStore, parent: RecordId, seq: i64) -> RecordId {
        let rs = RecordStore::new(store, ITEMS);
        let rec = rs
            .insert(vec![
                (ColumnId(2), Value::Uuid(parent.to_uuid())),
                (ColumnId(3), Value::Int(seq)),
            ])
            .unwrap();
        let mut batch = WriteBatch::new();
        let oi = OrderedIndex::new(IDX);
        let mut key = IndexKey::new();
        key.push(&Value::Uuid(parent.to_uuid())).unwrap();
        oi.put(&mut batch, key.as_bytes(), &rec);
        store.commit(batch).unwrap();
        rec
    }

    #[test]
    fn catalog_bytes_do_not_grow_with_children() {
        let field = QueryBackedField::new("all_items", ITEMS, ColumnId(2));
        let base = field.catalog_bytes().len();
        let store = MemoryStore::new();
        let parent = RecordId::new_v7();
        for i in 0..200 {
            insert_child(&store, parent, i);
        }
        // The definition encoding is independent of the child count (R1).
        assert_eq!(field.catalog_bytes().len(), base);
        assert!(base < 64, "definition should be tiny, got {base} bytes");
    }

    #[test]
    fn resolve_pages_children_without_duplicates() {
        let store = MemoryStore::new();
        let parent = RecordId::new_v7();
        for i in 0..10 {
            insert_child(&store, parent, i);
        }
        // A different parent's children must never appear.
        let other = RecordId::new_v7();
        for i in 0..3 {
            insert_child(&store, other, i);
        }
        let parent_rec = Record::new(parent, 1, 1, vec![]).unwrap();

        let field = QueryBackedField::new("all_items", ITEMS, ColumnId(2));
        let resolver = MimicResolver::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(IDX, vec![ColumnId(2)])],
        );

        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = resolver
                .resolve(&field, &parent_rec, 4, cursor, None)
                .unwrap();
            for r in &page.rows {
                match r.values.iter().find(|(c, _)| *c == ColumnId(3)).unwrap().1 {
                    Value::Int(s) => seen.push(s),
                    ref other => panic!("expected int, got {other:?}"),
                }
            }
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(seen, (0..10).collect::<Vec<i64>>());
    }

    #[test]
    fn resolve_uses_the_declared_index() {
        let store = MemoryStore::new();
        let parent = RecordId::new_v7();
        insert_child(&store, parent, 1);
        let parent_rec = Record::new(parent, 1, 1, vec![]).unwrap();
        let field = QueryBackedField::new("all_items", ITEMS, ColumnId(2));

        let desc = IndexDescriptor::ordered(IDX, vec![ColumnId(2)]);
        // With the index declared, the planner must pick an equality seek, never a scan.
        let exec = Executor::with_indexes(&store, vec![desc.clone()]);
        let spec = QuerySpec {
            table_id: ITEMS,
            predicate: Some(Predicate::Eq(ColumnId(2), Value::Uuid(parent.to_uuid()))),
            sort: vec![SortKey::asc(ID_COLUMN)],
            columns: None,
            limit: Some(10),
            cursor: None,
            snapshot_ts: None,
            limits: QueryLimits::default(),
        };
        assert!(matches!(
            exec.explain(&spec),
            crate::Plan::OrderedEquality { .. }
        ));

        // Without the index, it degrades to a scan (documented, Exp.5 R4).
        let no_idx = Executor::new(&store);
        assert_eq!(no_idx.explain(&spec), crate::Plan::FullScan);

        let resolver = MimicResolver::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(IDX, vec![ColumnId(2)])],
        );
        assert_eq!(
            resolver
                .resolve(&field, &parent_rec, 10, None, None)
                .unwrap()
                .rows
                .len(),
            1
        );
    }

    #[test]
    fn resolve_enforces_page_size_ceiling() {
        let store = MemoryStore::new();
        let parent = RecordId::new_v7();
        for i in 0..50 {
            insert_child(&store, parent, i);
        }
        let parent_rec = Record::new(parent, 1, 1, vec![]).unwrap();
        let mut field = QueryBackedField::new("all_items", ITEMS, ColumnId(2));
        field.limits = QueryLimits {
            max_page_size: 5,
            ..QueryLimits::default()
        };
        let resolver = MimicResolver::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(IDX, vec![ColumnId(2)])],
        );
        let page = resolver
            .resolve(&field, &parent_rec, 1000, None, None)
            .unwrap();
        assert_eq!(page.rows.len(), 5);
        assert!(page.next_cursor.is_some());
    }
}
