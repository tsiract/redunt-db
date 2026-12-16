# TASKS.md — ReduntDB Phase 0 Work Inventory

Legend: `[x]` done · `[~]` in progress · `[ ]` todo · `[!]` blocked.
Scope note: current directive is **documentation first**; Rust prototypes are gated
behind approval and are not started.

## A. Research (Deliverable A — §3 systems + §3.8 additional systems)

Core deep-dives:

- [x] `docs/research/mongodb.md`
- [x] `docs/research/postgresql.md`
- [x] `docs/research/yugabytedb.md`
- [x] `docs/research/cockroachdb.md`
- [x] `docs/research/materialize.md`
- [x] `docs/research/scylladb.md`
- [x] `docs/research/foundationdb.md`
- [x] `docs/research/tikv.md`
- [x] `docs/research/storage-engine-comparison.md`

Additional systems (`PLAN.md` §3.8):

- [x] `docs/research/tidb.md`
- [x] `docs/research/rocksdb.md`
- [x] `docs/research/cassandra.md`
- [x] `docs/research/redis.md`
- [x] `docs/research/surrealdb.md`
- [x] `docs/research/ferretdb.md`
- [x] `docs/research/duckdb.md`
- [x] `docs/research/singlestore.md`
- [x] `docs/research/pinot.md`
- [x] `docs/research/clickhouse.md`

Cross-system synthesis:

- [x] `docs/research/feature-analysis-matrix.md` — piece-by-piece feature analysis of every reference system (Part A: 10 cross-cutting matrices; Part B: 12 trade-off analyses; Part C: ReduntDB feature inventory; Part D: `PLAN.md` §13 Q1–Q37 traceability; Gaps & open questions).

## B. Architecture specification (Deliverable B)

- [x] `docs/architecture/reduntdb-overview.md` (canonical)
- [x] `docs/architecture/data-model.md`
- [x] `docs/architecture/record-format.md`
- [x] `docs/architecture/storage-engine.md`
- [x] `docs/architecture/indexing.md`
- [x] `docs/architecture/transaction-model.md`
- [x] `docs/architecture/projection-engine.md`
- [x] `docs/architecture/query-execution.md`
- [x] `docs/architecture/distributed-architecture.md`
- [x] `docs/architecture/partitioning.md`
- [x] `docs/architecture/replication.md`
- [x] `docs/architecture/rust-architecture.md`
- [x] `docs/architecture/phase-1-roadmap.md` (Deliverable F)
- [x] `docs/architecture/recovery.md`

## C. Architecture Decision Records (Deliverable E)

- [x] `docs/decisions/ADR-001-storage-engine.md`
- [x] `docs/decisions/ADR-002-record-identifiers.md`
- [x] `docs/decisions/ADR-003-record-format.md`
- [x] `docs/decisions/ADR-004-indexing.md`
- [x] `docs/decisions/ADR-005-transaction-model.md`
- [x] `docs/decisions/ADR-006-projection-engine.md`
- [x] `docs/decisions/ADR-007-partitioning.md`
- [x] `docs/decisions/ADR-008-concurrency-model.md`

## D. Experiment designs (Deliverable C — design portion)

- [x] `docs/experiments/record-storage.md` (Exp. 1)
- [x] `docs/experiments/indexing.md` (Exp. 2)
- [x] `docs/experiments/transactions.md` (Exp. 3)
- [x] `docs/experiments/projections.md` (Exp. 4)
- [x] `docs/experiments/query-mimic.md` (Exp. 5)
- [x] `docs/experiments/concurrency.md` (Exp. 6)
- [x] `docs/experiments/partitioning.md` (Exp. 7)
- [x] `docs/experiments/replication.md` (Exp. 8)

## E. Benchmarks (Deliverable D — methodology portion)

- [x] `docs/benchmarks/methodology.md`
- [x] `docs/benchmarks/environment.md`
- [x] `docs/benchmarks/results.md` (pending real measurements)
- [x] `docs/benchmarks/conclusions.md` (pending real measurements)

## F. Prototype implementation (Deliverable C — code portion) — NOT STARTED

- [ ] Scaffold Rust workspace (`Cargo.toml`, `crates/`, `rust-toolchain.toml`)
- [x] `Makefile` with `dev`, `kill`, `check`, `test`, `bench`, `clean` (docs-stage aware; becomes active once the workspace exists)
- [ ] `redunt-core` (IDs, values, schema, encoding, record)
- [ ] `redunt-storage` (engine, store, WAL, transactions)
- [ ] `redunt-index` (hash, ordered, canonical key)
- [ ] `redunt-query` (filter + query-backed field execution)
- [ ] `redunt-projection` (lineage, backfill, incremental maintenance)
- [ ] `redunt-partition` (virtual partitions, placement, epochs)
- [ ] `redunt-server` (binary)
- [ ] `benches/` (criterion) incl. comparison vs redb
- [ ] `make check` green end-to-end

## G. Repository hygiene

- [x] `README.md`
- [x] `TASKS.md`
- [x] `.checkpoint.md`
- [x] `.gitignore`
- [x] `Makefile` (dev/kill/check contract)
- [x] Commit documentation and open the pull request (PR #2)
- [x] Commit the §3.8 deep-research notes + `feature-analysis-matrix.md`; update `.checkpoint.md`/`TASKS.md` to record the piece-by-piece analysis.
