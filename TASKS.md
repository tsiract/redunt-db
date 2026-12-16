# TASKS.md — ReduntDB Phase 0 Work Inventory

Legend: `[x]` done · `[~]` in progress · `[ ]` todo · `[!]` blocked.
Scope note: the earlier "documentation first" directive is **superseded**. Documentation is
complete; a Phase 0 **execution** directive authorized the Rust prototypes, which have now
started — M1 (record storage) and M2 (indexing) are implemented and measured. Later milestones
(transactions, projections, query, partitioning, replication) are still not started.

## A. Research (Deliverable A — §3 systems + §3.8 additional systems)

Core deep-dives:

- [x] `docs/inspirations/mongodb.md`
- [x] `docs/inspirations/postgresql.md`
- [x] `docs/inspirations/yugabytedb.md`
- [x] `docs/inspirations/cockroachdb.md`
- [x] `docs/inspirations/materialize.md`
- [x] `docs/inspirations/scylladb.md`
- [x] `docs/inspirations/foundationdb.md`
- [x] `docs/inspirations/tikv.md`
- [x] `docs/inspirations/storage-engine-comparison.md`

Additional systems (`PLAN.md` §3.8):

- [x] `docs/inspirations/tidb.md`
- [x] `docs/inspirations/rocksdb.md`
- [x] `docs/inspirations/cassandra.md`
- [x] `docs/inspirations/redis.md`
- [x] `docs/inspirations/surrealdb.md`
- [x] `docs/inspirations/ferretdb.md`
- [x] `docs/inspirations/duckdb.md`
- [x] `docs/inspirations/singlestore.md`
- [x] `docs/inspirations/pinot.md`
- [x] `docs/inspirations/clickhouse.md`

Cross-system synthesis:

- [x] `docs/inspirations/feature-analysis-matrix.md` — piece-by-piece feature analysis of every reference system (Part A: 10 cross-cutting matrices; Part B: 12 trade-off analyses; Part C: ReduntDB feature inventory; Part D: `PLAN.md` §13 Q1–Q37 traceability; Gaps & open questions).

## B. Architecture specification (Deliverable B)

- [x] `docs/plans/architecture/reduntdb-overview.md` (canonical)
- [x] `docs/plans/architecture/data-model.md`
- [x] `docs/plans/architecture/record-format.md`
- [x] `docs/plans/architecture/storage-engine.md`
- [x] `docs/plans/architecture/indexing.md`
- [x] `docs/plans/architecture/transaction-model.md`
- [x] `docs/plans/architecture/projection-engine.md`
- [x] `docs/plans/architecture/query-execution.md`
- [x] `docs/plans/architecture/distributed-architecture.md`
- [x] `docs/plans/architecture/partitioning.md`
- [x] `docs/plans/architecture/replication.md`
- [x] `docs/plans/architecture/rust-architecture.md`
- [x] `docs/plans/architecture/phase-1-roadmap.md` (Deliverable F)
- [x] `docs/plans/architecture/recovery.md`

## C. Architecture Decision Records (Deliverable E)

- [x] `docs/plans/decisions/ADR-001-storage-engine.md`
- [x] `docs/plans/decisions/ADR-002-record-identifiers.md`
- [x] `docs/plans/decisions/ADR-003-record-format.md`
- [x] `docs/plans/decisions/ADR-004-indexing.md`
- [x] `docs/plans/decisions/ADR-005-transaction-model.md`
- [x] `docs/plans/decisions/ADR-006-projection-engine.md`
- [x] `docs/plans/decisions/ADR-007-partitioning.md`
- [x] `docs/plans/decisions/ADR-008-concurrency-model.md`

## D. Experiment designs (Deliverable C — design portion)

- [x] `docs/plans/experiments/record-storage.md` (Exp. 1)
- [x] `docs/plans/experiments/indexing.md` (Exp. 2)
- [x] `docs/plans/experiments/transactions.md` (Exp. 3)
- [x] `docs/plans/experiments/projections.md` (Exp. 4)
- [x] `docs/plans/experiments/query-mimic.md` (Exp. 5)
- [x] `docs/plans/experiments/concurrency.md` (Exp. 6)
- [x] `docs/plans/experiments/partitioning.md` (Exp. 7)
- [x] `docs/plans/experiments/replication.md` (Exp. 8)

## E. Benchmarks (Deliverable D — methodology portion)

- [x] `docs/plans/benchmarks/methodology.md`
- [x] `docs/plans/benchmarks/environment.md`
- [x] `docs/plans/benchmarks/results.md` (Exp1 + Exp2 measured; other rows pending)
- [x] `docs/plans/benchmarks/conclusions.md` (pending real measurements)

## F. Prototype implementation (Deliverable C — code portion) — IN PROGRESS (M1 + M2 done)

- [x] Scaffold Rust workspace (`Cargo.toml`, `Cargo.lock`, `crates/`, `rust-toolchain.toml`)
- [x] `Makefile` with `dev`, `kill`, `check`, `test`, `bench`, `clean` (active; no docs-stage no-ops)
- [x] `redunt-core` (UUIDv7 IDs, values, schema, codec, record) — record format v1
- [x] `redunt-storage` (engine trait, keyspace, record store, in-memory + redb substrate)
- [x] `redunt-index` (canonical order-preserving `IndexKey`, ordered + hash indexes)
- [x] `redunt-server` (binary; Phase 0 dev harness behind `make dev`; no wire protocol yet)
- [x] `benches/` (Criterion) — `record_codec`, `index_lookup`, `storage_compare` (vs in-memory)
- [x] `make check` green end-to-end (fmt + clippy `-D warnings` + build + 43 tests)
- [ ] `redunt-storage`: WAL + transactions (snapshot isolation) — **M3**
- [ ] `redunt-query` (filter + query-backed field execution) — M5
- [ ] `redunt-projection` (lineage, backfill, incremental maintenance) — M4
- [ ] `redunt-partition` (virtual partitions, placement, epochs) — M7
- [ ] Replication feasibility using an established Raft library — M8

## G. Repository hygiene

- [x] `README.md`
- [x] `TASKS.md`
- [x] `.checkpoint.md`
- [x] `.gitignore`
- [x] `Makefile` (dev/kill/check contract)
- [x] Commit documentation and open the pull request (PR #2)
- [x] Commit the §3.8 deep-research notes + `feature-analysis-matrix.md`; update `.checkpoint.md`/`TASKS.md` to record the piece-by-piece analysis.
- [x] Reorganize `docs/` into two tiers — `docs/inspirations/` (reference research) + `docs/plans/` (our architecture/decisions/experiments/benchmarks) — via `git mv`, and rewrite all relative links (0 broken).
- [x] `docs/plans/README.md` — plans index + master plan mapping `PLAN.md` §17 deliverables A–F to documents.
