//! Query-execution kernel and `QUERY MIMIC` field benchmarks (Exp.5;
//! `query-execution.md`, ADR-006).
//!
//! A dedicated percentile pass mirroring `transactions.rs`: every workload keeps
//! its raw per-operation samples and reports nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`), plus throughput, memory (RSS) and host metadata.
//!
//! | Workload | Measures |
//! |----------|----------|
//! | first_page | resolve the first page of one parent's children through the `QUERY MIMIC` field |
//! | next_page | resolve the page after a returned keyset cursor |
//! | random_page | resolve a page resuming from a cursor at a random depth |
//! | mimic_indexed | first-page resolve with the child index declared (ordered-equality seek) |
//! | mimic_unindexed | the same resolve with no index: full scan + residual filter (documented degradation) |
//!
//! A query-backed field stores only a compiled query definition — never the child
//! rows or pointers to them — so resolving it rewrites the field into a bounded
//! child-table query. Datasets are sized through [`redunt_bench::tiers::pick`], so
//! the reduced (default) and heavy tiers differ only in size, never in logic.

use std::hint::black_box;

use redunt_bench::report::{batch_row, lat_row, print_report, rss_kib, Report};
use redunt_bench::stats::{time_ns, Latency};
use redunt_bench::SplitMix64;
use redunt_core::schema::ColumnId;
use redunt_core::{Record, RecordId, Value};
use redunt_index::{Index, IndexKey, OrderedIndex};
use redunt_query::{
    Executor, IndexDescriptor, MimicResolver, Plan, Predicate, QueryBackedField, QuerySpec,
};
use redunt_storage::{MemoryStore, RecordStore, StorageEngine, WriteBatch};

/// The child (source) table the `QUERY MIMIC` field reads.
const CHILD_TABLE: u64 = 20;
/// The child column that references the parent id.
const PARENT_COL: ColumnId = ColumnId(2);
/// A payload column so a resolved row carries more than just the foreign key.
const SEQ_COL: ColumnId = ColumnId(3);
/// The ordered index id over the child parent column.
const IDX: u64 = 200;
/// The page size requested from every resolve.
const PAGE_SIZE: usize = 10;

/// Insert one child of `parent` and maintain the ordered index over the parent
/// column in the same store the resolver reads (the pattern the kernel tests use).
fn insert_child(store: &MemoryStore, parent: RecordId, seq: i64) -> RecordId {
    let rs = RecordStore::new(store, CHILD_TABLE);
    let rec = rs
        .insert(vec![
            (PARENT_COL, Value::Uuid(parent.to_uuid())),
            (SEQ_COL, Value::Int(seq)),
        ])
        .expect("insert child");
    let mut batch = WriteBatch::new();
    let oi = OrderedIndex::new(IDX);
    let mut key = IndexKey::new();
    key.push(&Value::Uuid(parent.to_uuid())).expect("index key");
    oi.put(&mut batch, key.as_bytes(), &rec);
    store.commit(batch).expect("commit index entry");
    rec
}

fn main() {
    let _dir = tempfile::tempdir().expect("tempdir");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    let store = MemoryStore::new();
    let n_parents: usize = redunt_bench::tiers::pick(200, 1_000);
    let children_per_parent: usize = redunt_bench::tiers::pick(40, 200);

    // Parents are plain identities; a `QUERY MIMIC` field resolves a parent's
    // children by filtering the child table on the parent id (no join, no child
    // pointers stored in the parent).
    let parent_ids: Vec<RecordId> = (0..n_parents).map(|_| RecordId::new_v7()).collect();
    let parent_recs: Vec<Record> = parent_ids
        .iter()
        .map(|id| Record::new(*id, 1, 1, Vec::new()).expect("parent record"))
        .collect();

    // Interleave children round-robin across parents so a parent's rows are spread
    // through the table: an unindexed scan must read ~page_size * parents rows to
    // find one parent's page, which is exactly the cost the index avoids.
    let n_children = n_parents * children_per_parent;
    let ((), load_ns) = time_ns(|| {
        for seq in 0..children_per_parent {
            for &pid in &parent_ids {
                insert_child(&store, pid, seq as i64);
            }
        }
    });
    rows.push(batch_row(
        "load_children",
        "memory",
        n_children as u64,
        load_ns,
        "rows/s",
        format!(
            "load {n_parents} parents x {children_per_parent} interleaved children and maintain the \
             parent-column index (setup, two commits per child)"
        ),
    ));

    let field = QueryBackedField::new("all_items", CHILD_TABLE, PARENT_COL);
    let indexed = MimicResolver::with_indexes(
        &store,
        vec![IndexDescriptor::ordered(IDX, vec![PARENT_COL])],
    );
    let unindexed = MimicResolver::new(&store);

    // The planner must pick an index seek with the index declared and a full scan
    // without it (Exp.5 R4) — asserted once, never assumed.
    let mut probe = QuerySpec::new(CHILD_TABLE);
    probe.predicate = Some(Predicate::Eq(
        PARENT_COL,
        Value::Uuid(parent_ids[0].to_uuid()),
    ));
    probe.limit = Some(PAGE_SIZE);
    assert!(matches!(
        Executor::with_indexes(
            &store,
            vec![IndexDescriptor::ordered(IDX, vec![PARENT_COL])]
        )
        .explain(&probe),
        Plan::OrderedEquality { .. }
    ));
    assert_eq!(Executor::new(&store).explain(&probe), Plan::FullScan);

    // first_page: resolve the first page of one parent's children.
    let mut samples = Vec::with_capacity(n_parents);
    for rec in &parent_recs {
        let (page, ns) = time_ns(|| {
            indexed
                .resolve(&field, rec, PAGE_SIZE, None, None)
                .expect("first page")
        });
        assert_eq!(page.rows.len(), PAGE_SIZE.min(children_per_parent));
        black_box(&page);
        samples.push(ns);
    }
    rows.push(lat_row(
        "first_page",
        "memory",
        n_parents as u64,
        Latency::from_nanos(samples),
        "pages/s",
        format!(
            "resolve the first {PAGE_SIZE}-row page of one parent's children through the QUERY MIMIC \
             field (ordered-equality seek)"
        ),
    ));

    // next_page: resolve the page following a returned keyset cursor.
    let mut samples = Vec::with_capacity(n_parents);
    for rec in &parent_recs {
        let first = indexed
            .resolve(&field, rec, PAGE_SIZE, None, None)
            .expect("warm first page");
        let cursor = first.next_cursor;
        let (page, ns) = time_ns(|| {
            indexed
                .resolve(&field, rec, PAGE_SIZE, cursor.clone(), None)
                .expect("next page")
        });
        black_box(&page);
        samples.push(ns);
    }
    rows.push(lat_row(
        "next_page",
        "memory",
        n_parents as u64,
        Latency::from_nanos(samples),
        "pages/s",
        "resolve the page after a returned keyset cursor (the cursor carries the snapshot pin)"
            .into(),
    ));

    // random_page: walk to a random depth (untimed), then time the resolve there.
    let mut rng = SplitMix64::new(0x5eed_0005);
    let max_pages = children_per_parent.div_ceil(PAGE_SIZE);
    let mut samples = Vec::with_capacity(n_parents);
    for rec in &parent_recs {
        let depth = if max_pages > 1 {
            (rng.below((max_pages - 1) as u64) as usize) + 1
        } else {
            1
        };
        let mut cursor = None;
        for _ in 0..depth {
            let page = indexed
                .resolve(&field, rec, PAGE_SIZE, cursor, None)
                .expect("walk");
            cursor = page.next_cursor;
        }
        let (page, ns) = time_ns(|| {
            indexed
                .resolve(&field, rec, PAGE_SIZE, cursor.clone(), None)
                .expect("random page")
        });
        black_box(&page);
        samples.push(ns);
    }
    rows.push(lat_row(
        "random_page",
        "memory",
        n_parents as u64,
        Latency::from_nanos(samples),
        "pages/s",
        format!(
            "resolve the page at a random depth (walked untimed over a {max_pages}-page fan-out, then timed)"
        ),
    ));

    // indexed_vs_unindexed: the same resolve with and without the child index.
    let n_probe = redunt_bench::tiers::pick(100, 500).min(n_parents);
    let mut idx_samples = Vec::with_capacity(n_probe);
    let mut scan_samples = Vec::with_capacity(n_probe);
    for rec in parent_recs.iter().take(n_probe) {
        let (page, ns) = time_ns(|| {
            indexed
                .resolve(&field, rec, PAGE_SIZE, None, None)
                .expect("indexed")
        });
        assert_eq!(page.rows.len(), PAGE_SIZE.min(children_per_parent));
        black_box(&page);
        idx_samples.push(ns);

        let (page, ns) = time_ns(|| {
            unindexed
                .resolve(&field, rec, PAGE_SIZE, None, None)
                .expect("unindexed")
        });
        assert_eq!(page.rows.len(), PAGE_SIZE.min(children_per_parent));
        black_box(&page);
        scan_samples.push(ns);
    }
    rows.push(lat_row(
        "mimic_indexed",
        "memory",
        n_probe as u64,
        Latency::from_nanos(idx_samples),
        "pages/s",
        "ordered-equality seek on the child parent-column index (planner picks OrderedEquality)"
            .into(),
    ));
    rows.push(lat_row(
        "mimic_unindexed",
        "memory",
        n_probe as u64,
        Latency::from_nanos(scan_samples),
        "pages/s",
        "same resolve with no index declared: full scan + residual filter (documented degradation)"
            .into(),
    ));

    let rss_end = rss_kib();
    print_report(&Report {
        title: "query kernel / QUERY MIMIC — percentile pass (Exp.5)",
        env_id: "(see environment.md; Exp.5 run)",
        extra: Vec::new(),
        tier: true,
        rows: &rows,
        rss_start_kib: rss_start,
        rss_end_kib: rss_end,
        footnotes: vec![
            "'memory' isolates ReduntDB's own cost (query kernel + index seek) and is NOT a durable engine.",
            "percentiles are nearest-rank over raw per-operation samples (redunt_bench::stats).",
        ],
    });
}
