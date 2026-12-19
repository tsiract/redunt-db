//! Physical-projection benchmarks (Exp.4; ADR-006, `projection-engine.md`).
//!
//! A dedicated percentile pass mirroring `transactions.rs`: every workload keeps
//! its raw per-operation samples and reports nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`), plus throughput, memory (RSS) and host metadata.
//!
//! | Workload | Measures | API |
//! |----------|----------|-----|
//! | initial_backfill | consistent-snapshot backfill of a two-table row join | [`ProjectionEngine::build`] |
//! | incremental_update | one committed source change applied to a READY row projection | [`ProjectionEngine::maintain`] |
//! | recompute_full | a full rebuild of the same projection — the baseline incremental avoids | [`ProjectionEngine::build`] |
//! | projection_lag | the lag-metadata read cost | [`ProjectionEngine::lag`] |
//! | fan_out_backfill / fan_out_incremental | an incrementally maintained aggregate over a one-to-many join | `maintain` on an `Aggregate` projection |
//!
//! Datasets are sized through [`redunt_bench::tiers::pick`], so the reduced
//! (default) and heavy tiers differ only in size, never in logic.

use std::hint::black_box;

use redunt_bench::report::{batch_row, lat_row, print_report, rss_kib, Report};
use redunt_bench::stats::{time_ns, Latency};
use redunt_bench::SplitMix64;
use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
use redunt_core::{RecordId, Value};
use redunt_index::IndexKind;
use redunt_projection::engine::DEFAULT_MAINTENANCE_LIMIT;
use redunt_projection::{
    AggFunc, ChangeTrackingStore, FieldOrigin, IndexDef, JoinKey, OutputField,
    ProjectionDefinition, ProjectionEngine, ProjectionId, ProjectionKind,
};
use redunt_storage::{MemoryStore, RecordStore, StorageEngine};

/// The authoritative source table ids.
const USERS: u64 = 20;
/// The authoritative source table ids.
const ORDERS: u64 = 10;
/// Source column ids.
const USER_NAME: ColumnId = ColumnId(2);
/// Source column ids.
const ORDER_USER: ColumnId = ColumnId(2);
/// Source column ids.
const ORDER_AMOUNT: ColumnId = ColumnId(3);

/// The shared substrate: a change feed over an in-memory engine, so the
/// projection engine sees exactly the committed source changes.
type Tracked = ChangeTrackingStore<MemoryStore>;

/// A row projection joining each order to its user's name, with an independent
/// ordered index on the joined name (a physical read model, not a view).
fn order_flat_def(id: ProjectionId, name: &str) -> ProjectionDefinition {
    ProjectionDefinition::builder(id, name)
        .expect("valid name")
        .kind(ProjectionKind::Row)
        .anchor("orders")
        .source("orders", ORDERS)
        .source("users", USERS)
        .relation(
            "orders_user",
            JoinKey {
                alias: "orders".into(),
                column: ORDER_USER,
            },
            JoinKey {
                alias: "users".into(),
                column: ID_COLUMN,
            },
        )
        .field(OutputField {
            name: "order_id".into(),
            ty: ColumnType::Uuid,
            nullable: false,
            origin: FieldOrigin::SourceColumn {
                alias: "orders".into(),
                column: ID_COLUMN,
            },
        })
        .field(OutputField {
            name: "customer_name".into(),
            ty: ColumnType::String,
            nullable: true,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: USER_NAME,
            },
        })
        .primary_key(vec!["order_id".into()])
        .index(IndexDef {
            name: "by_name".into(),
            kind: IndexKind::Ordered,
            columns: vec!["customer_name".into()],
        })
        .build()
        .expect("valid definition")
}

/// An aggregate projection: one row per user with COUNT/SUM/MIN/MAX over their
/// orders (the one-to-many fan-out case).
fn order_totals_def(id: ProjectionId, name: &str) -> ProjectionDefinition {
    ProjectionDefinition::builder(id, name)
        .expect("valid name")
        .kind(ProjectionKind::Aggregate {
            group_by: vec!["user_id".into()],
        })
        .anchor("users")
        .source("users", USERS)
        .source("orders", ORDERS)
        .relation(
            "orders_user",
            JoinKey {
                alias: "orders".into(),
                column: ORDER_USER,
            },
            JoinKey {
                alias: "users".into(),
                column: ID_COLUMN,
            },
        )
        .field(OutputField {
            name: "user_id".into(),
            ty: ColumnType::Uuid,
            nullable: false,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ID_COLUMN,
            },
        })
        .field(OutputField {
            name: "order_count".into(),
            ty: ColumnType::Int,
            nullable: false,
            origin: FieldOrigin::Count {
                alias: "orders".into(),
            },
        })
        .field(OutputField {
            name: "total".into(),
            ty: ColumnType::Int,
            nullable: true,
            origin: FieldOrigin::Aggregate {
                func: AggFunc::Sum,
                alias: "orders".into(),
                column: ORDER_AMOUNT,
            },
        })
        .field(OutputField {
            name: "min_amount".into(),
            ty: ColumnType::Int,
            nullable: true,
            origin: FieldOrigin::Aggregate {
                func: AggFunc::Min,
                alias: "orders".into(),
                column: ORDER_AMOUNT,
            },
        })
        .field(OutputField {
            name: "max_amount".into(),
            ty: ColumnType::Int,
            nullable: true,
            origin: FieldOrigin::Aggregate {
                func: AggFunc::Max,
                alias: "orders".into(),
                column: ORDER_AMOUNT,
            },
        })
        .primary_key(vec!["user_id".into()])
        .build()
        .expect("valid definition")
}

/// Allocate a fresh id and create `def` in the catalog (its id is overwritten).
fn create_projection(
    engine: &ProjectionEngine<&Tracked>,
    mut def: ProjectionDefinition,
) -> ProjectionId {
    let catalog = engine.catalog();
    let id = catalog.allocate_id().expect("allocate projection id");
    def.id = id;
    catalog.create(&def).expect("create projection");
    id
}

/// The highest commit timestamp currently visible across the given sources.
fn max_commit_ts<S: StorageEngine>(stores: &[&RecordStore<S>], ids: &[RecordId]) -> u64 {
    let mut max = 0u64;
    for id in ids {
        for store in stores {
            if let Some(rec) = store.get(*id).expect("read source") {
                max = max.max(rec.commit_timestamp);
            }
        }
    }
    max
}

fn main() {
    let _dir = tempfile::tempdir().expect("tempdir");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    let store = Tracked::new(MemoryStore::new());
    let engine = ProjectionEngine::new(&store);
    let users = RecordStore::new(&store, USERS);
    let orders = RecordStore::new(&store, ORDERS);

    let n_users: usize = redunt_bench::tiers::pick(500, 50_000);
    let n_orders: usize = redunt_bench::tiers::pick(2_000, 200_000);
    let k: usize = redunt_bench::tiers::pick(500, 5_000);

    // Seed the authoritative sources. Every insert is its own commit, so the
    // change feed observes each record exactly once, in commit order.
    let mut rng = SplitMix64::new(0x5eed_0001);
    let mut all_ids: Vec<RecordId> = Vec::with_capacity(n_users + n_orders);
    let mut user_ids: Vec<RecordId> = Vec::with_capacity(n_users);
    for i in 0..n_users {
        let id = users
            .insert(vec![(USER_NAME, Value::String(format!("user{i}")))])
            .expect("insert user");
        user_ids.push(id);
        all_ids.push(id);
    }
    for _ in 0..n_orders {
        let user = user_ids[(rng.below(n_users as u64)) as usize];
        let amount = (rng.below(1_000) as i64) + 1;
        let id = orders
            .insert(vec![
                (ORDER_USER, Value::Uuid(user.to_uuid())),
                (ORDER_AMOUNT, Value::Int(amount)),
            ])
            .expect("insert order");
        all_ids.push(id);
    }
    let sources = [&users, &orders];
    let snapshot = max_commit_ts(&sources, &all_ids);

    // initial_backfill: consistent-snapshot backfill of the row join.
    let flat = create_projection(&engine, order_flat_def(ProjectionId(0), "order_flat_bench"));
    let (build_stats, build_ns) =
        time_ns(|| engine.build(flat, snapshot).expect("initial backfill"));
    rows.push(batch_row(
        "initial_backfill",
        "memory",
        build_stats.rows,
        build_ns,
        "rows/s",
        format!(
            "backfill a 2-table equi-join over {n_orders} orders at snapshot_ts {snapshot}; \
             generation published atomically"
        ),
    ));

    // incremental_update: one committed source change, applied by a maintain pass.
    let mut samples = Vec::with_capacity(k);
    for _ in 0..k {
        let user = user_ids[(rng.below(n_users as u64)) as usize];
        let amount = (rng.below(1_000) as i64) + 1;
        let id = orders
            .insert(vec![
                (ORDER_USER, Value::Uuid(user.to_uuid())),
                (ORDER_AMOUNT, Value::Int(amount)),
            ])
            .expect("insert order");
        all_ids.push(id);
        let (out, ns) = time_ns(|| {
            engine
                .maintain(flat, DEFAULT_MAINTENANCE_LIMIT)
                .expect("maintain")
        });
        assert_eq!(out.applied, 1, "one source change must apply exactly once");
        samples.push(ns);
    }
    rows.push(lat_row(
        "incremental_update",
        "memory",
        k as u64,
        Latency::from_nanos(samples),
        "updates/s",
        "per maintain pass: scan the committed-change feed and rewrite the one affected row".into(),
    ));

    // recompute_full: rebuilding the whole projection is the baseline that
    // incremental maintenance avoids (Exp.4 incremental_vs_recompute).
    let snapshot2 = max_commit_ts(&sources, &all_ids);
    let recompute = create_projection(
        &engine,
        order_flat_def(ProjectionId(0), "order_flat_recompute"),
    );
    let (rs, rns) = time_ns(|| engine.build(recompute, snapshot2).expect("recompute"));
    rows.push(batch_row(
        "recompute_full",
        "memory",
        rs.rows,
        rns,
        "rows/s",
        "full rebuild of the whole dataset after the same changes; compare with \
         incremental_update (one change per maintain pass)"
            .to_string(),
    ));

    // projection_lag: the cost of reading the lag metadata a reader inspects.
    const LAG_CALLS: u64 = 100_000;
    let mut samples = Vec::with_capacity(LAG_CALLS as usize);
    for _ in 0..LAG_CALLS {
        let (lag, ns) = time_ns(|| engine.lag(flat).expect("lag"));
        black_box(lag);
        samples.push(ns);
    }
    rows.push(lat_row(
        "projection_lag",
        "memory",
        LAG_CALLS,
        Latency::from_nanos(samples),
        "calls/s",
        "read lag metadata: last applied source commit, pending changes, failures, last sync"
            .into(),
    ));

    // fan_out: an aggregate projection over the one-to-many join.
    let agg = create_projection(
        &engine,
        order_totals_def(ProjectionId(0), "order_totals_bench"),
    );
    let snapshot3 = max_commit_ts(&sources, &all_ids);
    let (bstats, bns) = time_ns(|| engine.build(agg, snapshot3).expect("aggregate backfill"));
    rows.push(batch_row(
        "fan_out_backfill",
        "memory",
        bstats.rows,
        bns,
        "rows/s",
        format!(
            "aggregate backfill: one group per user ({n_users} groups), COUNT/SUM/MIN/MAX over \
             ~{:.1} orders each",
            n_orders as f64 / n_users as f64
        ),
    ));

    let mut samples = Vec::with_capacity(k);
    for _ in 0..k {
        let user = user_ids[(rng.below(n_users as u64)) as usize];
        let amount = (rng.below(1_000) as i64) + 1;
        let id = orders
            .insert(vec![
                (ORDER_USER, Value::Uuid(user.to_uuid())),
                (ORDER_AMOUNT, Value::Int(amount)),
            ])
            .expect("insert order");
        all_ids.push(id);
        let (out, ns) = time_ns(|| {
            engine
                .maintain(agg, DEFAULT_MAINTENANCE_LIMIT)
                .expect("maintain aggregate")
        });
        assert_eq!(out.applied, 1, "one source change must apply exactly once");
        samples.push(ns);
    }
    rows.push(lat_row(
        "fan_out_incremental",
        "memory",
        k as u64,
        Latency::from_nanos(samples),
        "updates/s",
        "one new order applied as ordered COUNT/SUM/MIN/MAX deltas to its user's group".into(),
    ));

    let rss_end = rss_kib();
    print_report(&Report {
        title: "projections — percentile pass (Exp.4)",
        env_id: "(see environment.md; Exp.4 run)",
        extra: Vec::new(),
        tier: true,
        rows: &rows,
        rss_start_kib: rss_start,
        rss_end_kib: rss_end,
        footnotes: vec![
            "'memory' isolates ReduntDB's own cost (projection maintenance + change feed) and is NOT a durable engine.",
            "percentiles are nearest-rank over raw per-operation samples (redunt_bench::stats).",
        ],
    });
}
