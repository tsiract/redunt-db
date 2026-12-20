# TASKS.md — ReduntDB Phase 0 Work Inventory

Legend: `[x]` done · `[~]` in progress · `[ ]` todo · `[!]` blocked.
Scope note: the earlier "documentation first" directive is **superseded**. Documentation is
complete; a Phase 0 **execution** directive authorized the Rust prototypes, which have now
started — M1 (record storage), M2 (indexing), **M3 (single-node transactions + crash
recovery)**, **M4 (physical projection engine — M4.1–M4.5)**, **M5 (query execution +
query-backed `QUERY MIMIC` fields)**, **M6 (single-node database process + wire protocol +
shard-per-core runtime)**, **M7 (distributed partitioning: virtual partitions, rendezvous
placement, epoch-stamped partition map, ownership fencing, migration simulator)**,
**M8 (replication feasibility: per-partition log-shipping harness + encoded consistency/
durability contract, no custom Raft)**, **M9 (cluster management: control-plane membership
with failure domains, a failure-domain-aware allocator, safe rebalancing via
snapshot → catch-up → epoch bump → activate → retire, and a metadata catalog)**, and
**M10 (operational tooling: a dependency-light metrics registry with Prometheus exposition +
health/readiness + CRC-checked backup/restore + operator inspection in `redunt-ops`, the
runtime metrics/health/readiness/placement/projection-lag surface in `redunt-server`, and a
`redunt-cli` operator binary)** are implemented;
M3 is measured. The single-node process is now operable.

A 2026-12-17 **competitive-research re-validation** (delivered as
`docs/plans/reports/phase0-competitive-reassessment.md` and
`docs/plans/reports/phase0-proposal-challenges.md`) challenged every ReduntDB proposal against
PostgreSQL/MongoDB/CockroachDB/ScyllaDB/Cassandra/FoundationDB/TiDB/RocksDB/SQLite et al. Its
findings feed the milestone work: the code-only recommendations (REC-1 record-format
properties, REC-9 projection staleness correctness) are implemented with the code they
protect; the benchmark recommendations (REC-3/4/5/6) remain open experiments.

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
- [x] `docs/plans/decisions/ADR-009-order-preserving-key-encoding.md` (Phase 0.2 — fixed-width inverted big-endian `commit_ts`; LEB128 is not order-preserving)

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
- [x] `docs/plans/benchmarks/environment.md` (now records three `ENV-ID`s: `env-phase0-2026-12-16-a`, `env-phase0-2026-12-17-a`, `env-phase0-2026-12-17-b`)
- [x] `docs/plans/benchmarks/results.md` (Exp1 storage + codec, Exp2 indexing, **Exp3 transactions/WAL** measured — §3–§6; Exp4–Exp7 pending)
- [x] `docs/plans/benchmarks/conclusions.md` (findings F1–F7 + limitations recorded; remaining questions pending)

## F. Prototype implementation (Deliverable C — code portion) — IN PROGRESS (M1 + M2 + Phase 0.2 + M3 + M4 + M5 + M6 + M7 + M8 + M9 + M10 done)

- [x] Scaffold Rust workspace (`Cargo.toml`, `Cargo.lock`, `crates/`, `rust-toolchain.toml`)
- [x] `Makefile` with `dev`, `kill`, `check`, `test`, `bench`, `clean` (active; no docs-stage no-ops)
- [x] `redunt-core` (UUIDv7 IDs, values, schema, codec, record) — record format v1
- [x] `redunt-storage` (engine trait, keyspace, record store, in-memory + redb substrate)
- [x] `redunt-index` (canonical order-preserving `IndexKey`, ordered + hash indexes)
- [x] `redunt-tx` (WAL + MVCC record versions + OCC transactions) — **M3**
- [x] `redunt-projection` (durable catalog, declarative definitions, snapshot backfill, incremental maintenance, incremental aggregates) — **M4**
- [x] `redunt-server` (library + binary; **M6** wire protocol + shard-per-core runtime behind `make dev`)
- [x] `redunt-partition` (fixed virtual partitions, rendezvous placement, epoch-stamped map + fencing, migration simulator) — **M7**
- [x] `redunt-replica` (per-partition log-shipping harness: quorum commit, leader failover, snapshot/incremental catch-up, failure-domain spread, encoded consistency/durability contract) — **M8**
- [x] `redunt-cluster` (control plane: node membership + failure domains, failure-domain-aware allocator, safe rebalancing lifecycle, metadata catalog) — **M9**
- [x] `redunt-ops` (dependency-light ops toolkit: Prometheus metrics registry, health/readiness model, CRC-checked backup/restore container, placement/lag inspection renderers) — **M10**
- [x] `redunt-cli` (operator binary: wire commands + local backup/restore) — **M10**
- [x] `benches/` (Criterion) — `record_codec`, `index_lookup`, `storage_compare` (vs in-memory, redb, Fjall, SQLite), `transactions` (M3)
- [x] `make check` green end-to-end (fmt + clippy `-D warnings` + build + tests)

### F.1 Phase 0.2 — storage & index validation

- [x] Dedicated **percentile pass** (true p50/p90/p95/p99/max, nearest-rank over raw samples) in `storage_compare` and `record_codec`
- [x] Per-record insert latency **and** batch throughput measured separately; setup/execute/teardown isolated
- [x] Comparators **Fjall 2.11.2** and **SQLite (rusqlite 0.32.1)** added at matched per-commit durability; RocksDB **out of scope** on this disk (documented, not fabricated)
- [x] Codec decode-outlier investigation → host-scheduling artifact, recorded (`results.md` §3.2)
- [x] Environment metadata + benchmark config recorded (`environment.md` §3, `env-phase0-2026-12-17-a`)
- [x] Property/boundary tests for `IndexKey` (encode/decode/order/NUL-escaping/composite/descending) — 14 proptest + 2 tests
- [x] Property/boundary tests for the version key (inverted BE `commit_ts` ordering) in `redunt-storage`
- [x] Composite-key half-open range-boundary test
- [x] Index insertion/update-overhead benchmark (`index_write`)
- [x] **ADR-009** (version-key encoding) + correction of `storage-engine.md` §5.2–§5.4
- [ ] Larger tiers (100k / 1M / 10M) and concurrency/recovery-crash runs

### F.2 M3 — single-node transactions & crash recovery

Delivered in the new `redunt-tx` crate (`crates/redunt-tx`); single-node, scopes 1–2 only.

- [x] **Step 2 — versioned WAL** (`src/wal.rs`): file header `WAL_MAGIC`+version, length-prefixed
  CRC32 frames, explicit record types (`Begin`/`Put`/`Delete`/`Commit`/`Abort`/`Checkpoint`),
  transaction ids, deterministic ordering, torn-tail vs mid-log corruption distinction,
  replay, safe truncated/corrupted tails. 11 unit tests.
- [x] **Step 3 — atomic transactions** (`src/tx.rs`): typed API — begin, read, insert,
  insert_with_id, update, delete, commit, rollback; all-or-nothing commit; failed commit aborts
  cleanly. 14 tests (`tests/transactions.rs`).
- [x] **Step 4 — MVCC & snapshot reads** (`src/manager.rs`, ADR-009 key encoding): multiple
  committed versions, snapshot `ts` boundary, readers never see uncommitted writes, tombstones.
  7 tests (`tests/mvcc.rs`).
- [x] **Step 5 — OCC** (`src/manager.rs`): write-write conflict detection (first-committer-wins),
  deterministic `TxError::Conflict`, concurrent reader/writer tests. 8 tests (`tests/occ.rs`).
- [x] **Step 6 — crash & recovery harness** (`src/bin/fault_driver.rs` + `src/fault.rs` +
  `tests/recovery.rs`): **real child processes** (`SIGABRT` via `REDUNT_FAULT_POINT`) terminated
  at defined boundaries (before WAL write, after begin, after WAL sync before apply, after
  apply, during replay, during checkpoint); corruption/repeat-recovery/truncated-tail tests.
  11 tests.
- [x] **Step 7 — benchmarks** (`crates/redunt-bench/benches/transactions.rs`): begin/commit,
  single/multi-record tx, batch commit, snapshot reads, concurrent readers/writers, mixed
  workload, WAL throughput + sync overhead, recovery vs WAL size; percentiles + throughput +
  RSS + env metadata; recorded in `results.md` §6 (`env-phase0-2026-12-17-b`).
- [x] Durability ordering (WAL `fsync` before visibility/ack) implemented and documented
- [x] ADR-005 "Implementation status (M3)" + guarantee ledger kept honest (SI only, no GC, no
  distributed commit; process-crash ≠ power-loss)
- [ ] **Deferred (out of scope):** garbage collection / version reclamation; group commit;
  serializable isolation; distributed commit (scopes 4–5)

### F.3 M4 — physical projection engine

Delivered in `crates/redunt-projection` (six modules: `catalog`, `definition`, `storage`,
`source`, `change_feed`, `engine`, plus `aggregate`/`codec`/`error`). Scope is the *bounded*
operator set (`projection-engine.md` §3, ADR-006); the whole engine is not claimed.

- [x] **M4.1 — durable versioned typed catalog** (`catalog.rs`, `storage.rs`): `ProjectionCatalog`
  with monotonic id allocation, definition versioning, lifecycle states
  (`Defined → Building → Ready / Failed`) and validated transitions; own key spaces
  (`KS_PROJ_CATALOG`/`_RECORD`/`_INDEX`/`_STATE`/`_CHANGE`).
- [x] **M4.2 — typed declarative definitions** (`definition.rs`): `ProjectionDefinition`
  (kind, anchor, sources, relations, typed output fields, primary key, indexes) with
  `FieldOrigin::{SourceColumn, Count, Aggregate, Const, Arithmetic}`, builder + full
  `validate()` (join tree, nullability, cycles, lineage) and a canonical `encode`/`decode`.
- [x] **M4.3 — snapshot backfill + physical materialization** (`engine.rs` `build`,
  `source.rs`): one captured `snapshot_ts` (consistent snapshot), bounded `BUILD_BATCH` scans
  with a durable resume cursor, **build generations** with staging → atomic publish
  (generation pointer + watermark + lag durable *before* lifecycle flips to `Ready`),
  restart-safe resume, previous-generation GC.
- [x] **M4.4 — incremental maintenance** (`engine.rs` `maintain`, `change_feed.rs`): a
  `ChangeTrackingStore` decorator appends one feed entry per source record **inside the same
  commit batch** as the write; `maintain` filters by the projection's source tables (dependency
  registry from `lineage`), resolves affected anchors (relation index for parent→children),
  applies true commit-ordered deltas, advanced atomically with the watermark (idempotency key),
  and exposes lag via `LagMetadata`.
- [x] **M4.5 — deletes/tombstones + computed fields** (`aggregate.rs`): tombstone retraction;
  incremental `COUNT`/`SUM`/`MIN`/`MAX` (`AggState`) with correct extremum recovery on deletion
  (multiset), exact int/decimal summation with documented float degradation; computed
  `Arithmetic` output expressions.
- [x] Projection test harness (7 tests): join backfill, snapshot consistency + catch-up,
  incremental maintenance (insert/update/delete, parent rename), independent-index maintenance,
  aggregate COUNT/SUM/MIN/MAX maintenance, state guards + idempotent re-maintenance, and
  **REC-9 staleness correctness**.
- [x] **Deferred (out of scope for M4):** general multi-row grouping; child-side materialization
  in a row projection (explicit `Error::Unsupported`); sync-mode-specific atomic source abort
  (REC-9 second half); Exp4 (incremental-vs-recompute, fan-out, lag) still pending.

### F.4 M5 — query execution (`redunt-query`, `QUERY MIMIC` fields)

Delivered in the new `redunt-query` crate (`crates/redunt-query`); the **flat pipeline**
(`query-execution.md` QE-1), not a SQL engine (QE-6 fail-loud scope).

- [x] **Flat pipeline** (`src/exec.rs`): scan / index seek → residual filter → keyset bound →
  column projection → sort → limit → page + cursor, with row/page/group ceilings enforced as
  hard errors ([`Error::ResourceLimit`]), never silent truncation (ADR-008).
- [x] **Heuristic planner** (`src/plan.rs`, QE-3/QE-4/§5.1): hash-equality seek, ordered
  prefix/range scans, `OrderedScan` (an index used purely to provide a requested sort), and a
  full-scan fallback — scored so a usable index prefix is never silently ignored; `Plan::satisfies_sort`
  makes "does the access path provide the order" a first-class property.
- [x] **Two execution modes** (`src/exec.rs`): a bounded **ordered stream** (keyset exact,
  scan stops one row past the page, memory `O(page)`) when the plan provides the sort, and a
  **blocking sort** bounded by `max_rows_scanned` otherwise; both order by the single shared
  `compare_positions`, so streaming and cursor resumption never disagree.
- [x] **Predicates & keyset pagination** (`src/predicate.rs`, `src/cursor.rs`): SQL 3-valued
  logic (NULL never matches a comparison), top-level range extraction for the planner, and a
  snapshot-carrying opaque cursor; a proptest proves page-walk is a stable bijection.
- [x] **Streaming aggregation** (`src/aggregate.rs`): `COUNT`/`SUM`/`MIN`/`MAX`, grouped with a
  bounded group ceiling.
- [x] **Query-backed (`QUERY MIMIC`) fields** (`src/mimic.rs`): `QueryBackedField` +
  `MimicResolver::resolve` — an indexed sub-query (lookup or hash-equality) resolved on demand,
  with the nested query's limits capped by the parent's budget; **implemented, not deferred**.
- [x] Order agreement: the executor, keyset cursor, and canonical `IndexKey` codec share one
  total order (`src/value.rs::cmp_values`, `rank`), so a sort and an index scan are byte-identical.
- [x] Integration tests (`tests/mimic_pagination.rs`): keyset pagination bijection (proptest),
  hot-parent pages bounded + full coverage, unindexed resolution falls back to scan but stays
  correct, blocking sort across pages on a non-indexed column.
- [ ] **Deferred (out of scope for M5):** SQL surface/parser; JOIN execution (QE-1 — expressed as
  query-backed fields); distributed/shard-parallel query; Exp5 at ≥1M children (benchmark pending).

### F.5 M6 — single-node database process + wire protocol (`redunt-server`)

Delivered in `crates/redunt-server` as a **library + binary**, composing the M1–M5 subsystems
behind a wire protocol and a shard-per-core runtime (`phase-1-roadmap.md` WS6, ADR-008).

- [x] **Wire protocol** (`src/protocol.rs`): dependency-free, length-prefixed, CRC32-checked,
  versioned frames over `TcpStream`; request/response kinds for Ping, Health, CreateTable,
  ListTables, Insert, Get, Update, Delete, Query; a `Value` codec reusing the record-format tags
  so the system has one integer encoding. Rejects oversized lengths, CRC mismatches, unknown
  versions/kinds, and truncation; both endpoints roundtrip every message.
- [x] **Configuration** (`src/config.rs`): `ServerConfig` from `DEV_BIND`/`DEV_PORT`/`DEV_DIR`/
  `REDUNT_SHARDS`/`REDUNT_QUEUE_DEPTH` with validated defaults (shard count = available
  parallelism, capped), honouring the `make dev` environment.
- [x] **Shard-per-core runtime** (`src/shard.rs`, `src/runtime.rs`): each shard owns its own
  `Arc<RedbStore>` and one `TransactionManager` per hosted table; a table is a pure function of
  its name (`fnv1a_64` id → `% shard_count`), so routing and identity survive restarts with no
  shared counter. Requests are routed to the owner shard over a **bounded** channel and answered
  synchronously — no async task per storage op. Ping/Health/ListTables are answered by the
  runtime (aggregated across shards).
- [x] **Table catalog** (`src/shard.rs`): table registrations persist to `KS_CATALOG` and are
  replayed on startup, reopening each table's WAL.
- [x] **Testable server** (`src/runtime.rs` `Server`): `bind`/`local_addr`/`run` split so a test
  can learn the bound port; `serve` is the binary entry point.
- [x] Tests: 15 unit (protocol round-trips + corrupt/oversized/EOF rejection, config validation,
  shard create/insert/get, runtime routing/aggregation) + 2 **wire integration tests**
  (`tests/wire.rs`) driving a real socket end-to-end (create/insert/get/update/delete/query/
  list/health, cross-connection visibility, typed unknown-table error).
- [x] `make dev` / `make kill` / `make check` green; the process binds the port and serves.
- [ ] **Deferred (out of scope for M6, honesty boundary):** index DDL and projection DDL over the
  wire (needs a commit-time index-maintenance hook in the M3 manager — the next increment), so a
  table plans against an empty index set (a correct full scan); no authentication/TLS; no
  connection pooling (one thread per connection); distributed routing/replication (M7–M10).

### F.6 M7 — distributed partitioning (`redunt-partition`)

Delivered as a new, self-contained `crates/redunt-partition` library (ADR-007; `phase-1-roadmap.md`
WS7). It is the placement/routing layer only — deterministic, dependency-light (only `thiserror`),
and performs no IO. It implements the machinery WS8/WS9 will build on; it is **not** replication
and **not** distributed transactions.

- [x] **Fixed virtual partitions** (`src/ids.rs`, `src/keys.rs`): a stable `NodeId`/`VpId`,
  `DEFAULT_VP_COUNT = 4096` (independent of node count), `DEFAULT_REPLICATION_FACTOR = 3`; a
  `PartitionKey` maps to a VP with `hash(key) % vp_count` — a modulo by the **fixed** VP count,
  **never** `hash % node_count`.
- [x] **Colocation & bucketing** (`src/keys.rs`): records sharing a `PartitionKey` colocate
  (same VP → same owner); `PartitionKey::bucketed(b)` and `bucket_for` split an oversized
  parent/tenant across VPs so one huge key cannot become an unbounded hotspot.
- [x] **Rendezvous (HRW) placement** (`src/placement.rs`): owner = `argmax score(vp, node)`,
  deterministic with an explicit tie-break; a cluster seed re-scatters placement; replica-set
  *placement intent* (top-`rf`, distinct) is recorded but replication is not implemented.
  Modulo is documented as disallowed; consistent hashing is the fallback.
- [x] **Stable, dependency-free hashing** (`src/hash.rs`): FNV-1a + a SplitMix64 finalizer, so
  routing is reproducible across processes/restarts without a hashing dependency (verified
  against known FNV-1a vectors).
- [x] **Epoch-stamped partition map + fencing** (`src/map.rs`): a `PartitionMap` (`vp -> owner`,
  `ownership_epoch`, replica set, state, `topology_epoch`); `verify_owner`/`verify_token` reject
  a stale owner (epoch `<` current — the split-brain case, reported as `StaleEpoch` before the
  owner check) or a premature one; `commit_owner`/`apply_migration` bump the ownership epoch and
  the topology epoch. `mark_migrating` models the migrate/active/retiring states.
- [x] **Topology-epoch router** (`src/router.rs`): caches the map and refreshes **only** on a
  strictly newer `topology_epoch` (`Refresh::Adopted` / `Refresh::Stale`), so a delayed update
  can never roll routing backwards; `owner_of_key` is the end-to-end `key -> VP -> owner` route.
- [x] **Migration simulator** (`src/migration.rs`): `plan_rebalance`/`plan_between` compute the
  whole-VP moves a membership change causes; `MigrationPlan` reports `vps_moved`, `fraction`,
  `by_source`/`by_target`; `estimate_records_moved` sums the moved VPs' records.
- [x] Tests: **31 unit** (hashing vectors, key spread/colocation/bucketing, placement determinism
  & balance, map build/fencing/epochs, router refresh monotonicity, migration quantisation) +
  **5 property tests** (`tests/properties.rs`: owner total & deterministic, VP independent of node
  count, adding a node moves a **bounded** fraction `< 0.6` of VPs — the contrast with modulo —
  owner re-picks only when its node leaves, router never rolls back).
- [x] `make check` green.

**Honesty boundary (M7):** this crate computes and records *intended* replica placement but
implements **no** replication (no Raft, no log shipping, no quorum — WS8/M8) and **no** distributed
transactions (deferred, ADR-005). It is not yet wired into `redunt-server`'s request path: the M6
runtime is single-node (local shard-per-core placement, ADR-008), and VP-based cross-node routing
needs the transport/control plane that M8/M9 introduce. No benchmark number is claimed — movement
fractions are asserted as structural properties (Experiment 7 style), not measured throughput.

### F.7 M8 — replication feasibility (`redunt-replica`)

Delivered as a new, self-contained `crates/redunt-replica` library (`replication.md`; `phase-1-roadmap.md`
WS8). It is a deterministic **log-shipping simulator** plus an encoded consistency/durability
**contract** — **not** a consensus implementation: Phase 0 must not write a custom Raft
(`replication.md` §10), so the real protocol is deferred to an established library (OpenRaft /
`etcd-io/raft`) in the Experiment 8 spike. Dependency-light (only `thiserror` plus the sibling
`redunt-partition` identity/placement types); performs no IO.

- [x] **Replicated log** (`src/log.rs`): term-stamped entries addressed by a 1-based monotonic
  index, a **snapshot boundary** (`snapshot_index`/`snapshot_term`) for prefix **compaction**, and
  a divergent-suffix **truncate** — the per-partition Raft log that *is* the replicated WAL.
- [x] **Per-partition replica group / log-shipping harness** (`src/group.rs`): an RF-N (default 3)
  group with leader-based **quorum commit** — [`Commit::Committed`] only once a **majority** acks,
  otherwise an honest [`Commit::Pending`] (never reported durable); writes must go through the
  leader (`NotLeader`/`LeaderDown`).
- [x] **Leader failover** (`src/group.rs` `elect_successor`): models the *outcome* of a Raft
  election — only the live replica with the most up-to-date log can win (log-up-to-date rule) —
  without implementing the election algorithm; the committed prefix is never lost.
- [x] **Snapshot vs incremental catch-up** (`src/group.rs` `catch_up`/`install_snapshot`/
  `ship_incremental`): a replica whose needed entries were compacted away is caught up by a **full
  snapshot**, then resumes **incremental** shipping; compaction is rejected beyond the committed
  index.
- [x] **Read modes** (`src/read.rs`): `LinearizableLeader` / `LeaderLease` (strongly consistent)
  and `FollowerRead` with an explicitly **reported lag** (bounded-stale; ADR-006 "never claim
  freshness you do not have").
- [x] **Topology-aware placement** (`src/group.rs` `FailureDomain`/`spans_distinct_domains`):
  replicas carry a failure domain; a single domain cannot take a quorum when they are spread.
- [x] **Encoded consistency/durability contract** (`src/contract.rs`): `ConsistencyContract`
  states RF, quorum, tolerated failures, and the explicit non-goals (no cross-partition atomicity,
  no global consensus group, no leaderless/LWW), tests-asserted rather than merely documented.
- [x] Tests: **17 unit** (log append/compact/truncate, quorum commit + single-loss durability,
  below-quorum pending, leader-only writes, failover, snapshot-then-incremental catch-up, follower
  lag, quorum math, contract text) + **7 integration/property tests** (`tests/quorum.rs`: WS8
  acceptance 1–5 — survive one replica loss, never commit below quorum, failover preserves the
  committed prefix, compacted replica catches up by snapshot, partitions never share consensus
  state, and the Phase-1 contract is bounded).
- [x] `make check` green.

**Honesty boundary (M8):** this is a **simulator**, not Raft. It does **not** implement
terms/votes/`RequestVote`, `AppendEntries`-failure semantics, log-conflict resolution, pre-vote, or
membership change; it does **not** implement distributed transactions (2PC — deferred, ADR-005);
and it makes **no performance claim** — the quorum-write tax is an Experiment 8 / §12 question.
The real protocol is to be supplied by an established library; what this crate contributes is the
validated, documented **contract** that library must satisfy, plus an honest model of the
data-plane flow (quorum commit, failover outcome, catch-up path, placement spread). Not yet wired
into `redunt-server`'s request path (that needs M9's control plane + transport).

### F.8 M9 — cluster management (`redunt-cluster`)

Delivered as a new, self-contained `crates/redunt-cluster` library (ADR-007 §3.5;
`phase-1-roadmap.md` WS9). It is the **control plane**: node membership with failure domains, a
failure-domain-aware placement/allocator, safe rebalancing over WS7's epoch/fencing map, and a
metadata catalog. Deterministic, dependency-light (only `thiserror` plus the sibling
`redunt-partition`), and performs no IO.

- [x] **Node membership with failure domains** (`src/membership.rs`): a `Membership` kept sorted
  by node id, with `join`/`leave` bumping a membership **epoch** (so a stale view is detectable),
  duplicate/unknown/last-member rejection, `domain_of`, and `distinct_domains`.
- [x] **Failure-domain-aware allocator** (`src/allocator.rs`): the **owner** reuses WS7's
  rendezvous (HRW) selection, but the **replica set** is chosen to **spread across failure
  domains** — one replica per distinct domain, highest score first, then filled from the
  remaining highest-score nodes when domains `<` rf; `Allocation::spreads_across_domains` is the
  WS9 acceptance-2 predicate, and `Allocation::to_map` materialises the placement as an
  epoch-stamped `PartitionMap` (via the new additive `PartitionMap::from_entries`).
- [x] **Safe rebalancing** (`src/rebalance.rs`): a join/leave becomes a whole-VP move set
  (`plan_between`) driven through the ordered lifecycle `Snapshot → CatchUp → EpochBump →
  Activate → Retire` (ADR-007 §4.1); [`Rebalance::run`] advances every migration and
  [`ControlPlane::apply`] refuses to install the target map until all are complete, so the epoch
  bump (also the fencing token) can never precede catch-up; `build_target` bumps the ownership
  epoch only for VPs whose owner changed.
- [x] **Control plane** (`src/rebalance.rs` `ControlPlane`): owns membership + the current
  `PartitionMap` + the allocator; `bootstrap` builds the initial domain-aware map and
  `view()` hands the data plane an immutable snapshot to cache — the only thing the write path
  reads (WS9 acceptance 3).
- [x] **Metadata catalog** (`src/catalog.rs`): a versioned `Catalog` registering tables and
  projections (names + ids + definition versions), bumped on every mutation.
- [x] Tests: **16 unit** (membership ordering/epochs/errors, allocation determinism & spread,
  migration phase ordering, join/leave planning + fencing, catalog versioning) + **7
  integration/property tests** (`tests/cluster.rs`: WS9 acceptance 1–3 — join migrates safely,
  leave reassigns, placement spreads across domains, the control plane is off the write path,
  and proptests for bounded move fraction + min-rf distinct replicas).
- [x] `make check` green.

**Honesty boundary (M9):** the control plane is **not** itself replicated here — WS9 says its
state is "replicated via the same Raft machinery" as the data plane, which per `replication.md`
§10 is the deferred Experiment 8 library spike. This crate provides the control-plane *model*
(membership, domain-aware placement, the safe migration ordering, the catalog) and the
immutable-snapshot discipline that keeps it off the write path; it ships **no** bytes,
implements **no** replication/distributed transactions, and does **no** hotspot auto-splitting.
A VP whose owner is unchanged but whose replica *set* grew is not an owner migration and is not
in the plan (growing a replica set is WS8 log shipping, not a fencing event).

### F.9 M10 — operational tooling (`redunt-ops`, `redunt-server` ops surface, `redunt-cli`)

Delivered as a new, dependency-light `crates/redunt-ops` toolkit, an operational surface added to
`crates/redunt-server`, and a new `crates/redunt-cli` operator binary (`phase-1-roadmap.md` WS10).
It makes the **single-node** process operable; it is **not** a monitoring backend.

- [x] **Metrics registry with Prometheus exposition** (`redunt-ops/src/metrics.rs`): a small
  `Registry` of named counters/gauges/histograms over plain atomics (ADR-008: shard-per-core,
  shared-nothing) that renders the **Prometheus text exposition format** (`text/plain; version=0.0.4`:
  `# HELP`/`# TYPE`, cumulative `_bucket{le=…}` + `+Inf` + `_sum` + `_count`). Deliberately
  dependency-free (no `metrics`/`metrics-exporter-prometheus`), so the dependency graph stays
  empty and the exposition is asserted byte-for-byte.
- [x] **Health/readiness model** (`redunt-ops/src/health.rs`): a `HealthReport` evaluated from
  real [`Check`]s (never asserted) with a derived `Ok`/`Degraded` status and `is_ready`.
- [x] **CRC-checked backup/restore** (`redunt-ops/src/backup.rs`): a streaming
  (`MAGIC || version || entry*`) container over a data directory; `backup_dir` is deterministic
  (sorted) and streams 64 KiB chunks with a per-file CRC32; `restore_dir` verifies magic/version/
  every CRC and rejects unsafe paths (absolute, `..`, root, prefix) — a truncated or corrupted
  archive is a **hard error**, never a silent partial restore.
- [x] **Operator inspection renderers** (`redunt-ops/src/inspect.rs`): `render_placement`
  (per-owner VP counts + contiguous ranges + replica set, summed to `vp_count`) and
  `render_projection_lag`/`_lags` (lag + a derived `current` flag that is true only when
  `pending == 0 && failed == 0`).
- [x] **Runtime ops surface** (`redunt-server/src/observability.rs`, `runtime.rs`, `protocol.rs`,
  `shard.rs`): the runtime now owns an `Observability` built at boot from **real** recovery state
  (each shard's summed `RecoveryReport` + measured replay time) and records requests/writes/errors/
  commits/inserts/latency on the dispatch path; new wire kinds `Ready`/`Metrics`/`Placement`/
  `ProjectionLag` (with round-trip tests) are answered by the runtime; readiness probes the data
  directory for writability; `Placement` renders the real table→shard routing; `ProjectionLag`
  returns an explicit empty list (the single-node runtime maintains no projections).
- [x] **Operator CLI** (`redunt-cli`): a `redunt` binary + library with `ping`/`health`/`ready`/
  `metrics`/`placement`/`proj-lag`/`tables` (over the wire, Default server address from
  `--addr`/`DEV_BIND`/`DEV_PORT`) and local `backup`/`restore` (via `redunt-ops`).
- [x] Tests: **16 `redunt-ops` unit** (metrics 5, health 3, backup 5, inspect 3) + `redunt-server`
  ops-surface unit tests + **3 `redunt-cli` integration tests** (`tests/cli.rs`: live-server
  commands, backup/restore round-trip, parse routing).
- [x] `make check` green.
- [x] **WS10 acceptance:** (1) the §8 recovery quantities this process actually measures are
  emitted and scrapeable (`redunt_recovery_*`); (2) health/readiness reflect real state (data-dir
  probe → `Ready`); (3) an operator can inspect projection lag and partition placement; (4)
  backup/restore is verified by a test.
- [ ] **Deferred (WS10 honesty boundary):** `tracing` structured logs (config already supports the
  knobs; only the wire/metrics/health surface is wired); the `metrics`/`metrics-exporter-prometheus`
  ecosystem (a self-contained registry is used instead); §8 `wal_bytes_replayed`/`frames_replayed`/
  `checkpoint_lsn` are **not** emitted (the current WAL replay API does not expose them — nothing is
  invented); cluster-wide placement/lag history, retention, alerting, and dashboards; and the
  benchmark report remains the existing `results.md`/`conclusions.md` with their documented
  pending cells (no number is fabricated).

Then the later milestones:

- [x] `redunt-tx`: WAL + transactions (snapshot isolation) — **M3**
- [x] `redunt-projection` (durable catalog, declarations, backfill, incremental maintenance) — **M4**
- [x] `redunt-query` (filter + sort + aggregate + query-backed field execution) — **M5**
  (query-backed `QUERY MIMIC` fields implemented, not deferred — see F.4)
- [x] `redunt-server` (single-node process: wire protocol + shard-per-core runtime) — **M6**
- [x] `redunt-partition` (virtual partitions, rendezvous placement, epoch-stamped map + fencing, migration simulator) — **M7**
- [x] `redunt-replica` (per-partition log-shipping harness: quorum commit, failover, catch-up) + encoded consistency/durability contract — **M8** (established-Raft-library integration is the deferred Experiment 8 spike, per `replication.md` §10)
- [x] `redunt-cluster` (control plane: membership + failure domains, domain-aware allocator, safe rebalancing lifecycle, metadata catalog) — **M9**
- [x] Operational tooling: `redunt-ops` (metrics/Prometheus, health, backup/restore, inspection), the `redunt-server` ops surface (metrics/health/readiness/placement/projection-lag), and `redunt-cli` — **M10** (see F.9)

## G. Repository hygiene

- [x] `README.md`
- [x] `TASKS.md`
- [x] `.checkpoint.md`
- [x] `.gitignore`
- [x] `Makefile` (dev/kill/check contract)
- [x] **Permanent one-PR rule** (`PLAN.md` §20.12): exactly **one** existing project pull request
  for the entire lifecycle, carried by a single development branch; every milestone commit updates
  that same PR. Never create another PR or branch, never force-push or rewrite history, never merge
  without explicit authorization. **No branch name is documented in this repository.**
- [x] GitHub Actions workflow `.github/workflows/ci.yml` — runs `make check` on every pull
  request and push to `main`.
- [x] **Deterministic quality gate** — `make check` runs `scripts/quality-gate.sh`, a single
  gate (identical locally and in CI, so they cannot drift) that enforces:
  - **Determinism** — the active `rustc` must equal the pinned `rust-toolchain.toml` channel,
    and `Cargo.lock` must be present and in sync (`cargo metadata --locked`); all cargo
    invocations use `--locked`; `rustfmt.toml` + `clippy.toml` (`msrv = "1.92"`) pin the
    formatter and linter configuration.
  - **Formatting** — `cargo fmt --all -- --check`.
  - **Linting** — `cargo clippy --all-targets --all-features -D warnings`.
  - **Docs** — `RUSTDOCFLAGS="-D warnings" cargo doc` (broken/ambiguous intra-doc links fail).
  - **Build + test** — `cargo build --workspace --all-features` + `cargo test --all-features`.
  - **Duplicate-code detection** — `jscpd` (version-pinned) over `crates/` (`.jscpd.json`,
    `minTokens = 50`, `threshold = 3`); the gate fails when duplication exceeds the threshold.
- [x] Competitive-research re-validation reports
  (`docs/plans/reports/phase0-competitive-reassessment.md`,
  `docs/plans/reports/phase0-proposal-challenges.md`) committed; REC-1 + REC-9 implemented.
- [x] Commit the §3.8 deep-research notes + `feature-analysis-matrix.md`; update `.checkpoint.md`/`TASKS.md` to record the piece-by-piece analysis.
- [x] Reorganize `docs/` into two tiers — `docs/inspirations/` (reference research) + `docs/plans/` (our architecture/decisions/experiments/benchmarks) — via `git mv`, and rewrite all relative links (0 broken).
- [x] `docs/plans/README.md` — plans index + master plan mapping `PLAN.md` §17 deliverables A–F to documents.

## H. Phase 1 work inventory — IN PROGRESS (P1.1–P1.6)

Legend (unchanged): `[x]` Completed · `[~]` In progress · `[ ]` Not started · `[!]` Blocked.

**Phase 1 is the official development roadmap and tracking baseline** (`PLAN.md` §20). Its purpose
is to connect, prove, measure, harden, and finally distribute the single-node subsystems that
Phase 0 built and validated. Component-level acceptance criteria live in
`docs/plans/architecture/phase-1-roadmap.md` (WS1–WS10); this inventory is the actionable task
view. Sequencing runs P1.1 → P1.2 → P1.3 → P1.4 → P1.5 → P1.6, and each milestone must be
**completed and explicitly accepted** before the next begins (`PLAN.md` §20.11; `.checkpoint.md`).

**Initial status: every Phase 1 task is `[ ]` Not started.** No task below is completed, in
progress, or blocked. **The existence of a Phase 0 crate, simulator, or isolated test does not
complete a task** — a task is complete only when it satisfies the Phase 1 completion gate it
serves and the milestone is accepted.

> **Progress update (P1.1).** P1.1 is **implemented**; every P1.1 task below is `[x]` and its
> five completion gates (`PLAN.md` §20.5) are met: index and projection DDL work over the wire, a
> created index is **used** by a later query (proven by a scan-count assertion in
> `crates/redunt-server/tests/ddl.rs`), a created projection is **incrementally maintained** with
> lag read from real state, and the CLI/ops surface reflects real indexes and projections. The
> milestone is **awaiting explicit acceptance** (`PLAN.md` §20.10/§20.11) before P1.2 begins. The
> "Initial status" statement above is retained as the registration baseline.

### P1.1 - Full Single-Node End-to-End Integration

Objective: integrate all single-node subsystems so the complete path — wire protocol → shard
runtime → transactions → indexes → projections → query → ops surface — works end to end against
the real components, with no stub or placeholder path remaining. Scope: the single-node process's
current deferrals (`TASKS.md` §F.5–§F.9; `PLAN.md` §20.5).

- [x] Commit-time **index-maintenance hook** in the M3 transaction manager, so index DDL over the wire actually maintains indexes on write.
- [x] **Index DDL** over the wire (create/drop index) wired to the M3 manager.
- [x] **Projection DDL** over the wire (create/drop projection) wired to the projection engine.
- [x] Server-side **projection maintenance** invoked from the write path, with lag derived from real state.
- [x] **Query planner** plans against the real index set the DDL installed (no silent full scan when an index exists).
- [x] **CLI and ops surface** reflect the real database (indexes, projections, lag).
- [x] No stub, TODO, or placeholder remains on the integrated path.

**Completion criteria** (`PLAN.md` §20.5): a client can create tables, insert/read/update records,
**create indexes and projections**, and query, all over the wire; a created index is **used** by a
subsequent query; a created projection is **incrementally maintained** with lag reported from real
state; no stub remains; `make check` green; `PLAN.md`/`TASKS.md`/`.checkpoint.md` updated.

> **Status: all five completion criteria are met** (`crates/redunt-server/tests/ddl.rs` proves an
> index is used via a scan-count assertion and a projection is maintained with real lag; the
> `redunt-cli` tests prove the operator surface reflects real indexes/projections; no stub remains
> on the integrated path; `make check` is green). P1.1 awaits **explicit acceptance** before P1.2.

### P1.2 - Correctness, Reliability and Fault Injection

Objective: validate correctness under failures across the **integrated single-node system**, not
only at the transaction layer. Scope: extend the real child-process fault harness established in
M3 (`REDUNT_FAULT_POINT`, `SIGABRT`) across the integrated path (`PLAN.md` §20.6).

- [x] Define the written **fault matrix** (minimum: crash before WAL write; after begin; after WAL sync before apply; after apply; during replay; during checkpoint; during an index update; during projection maintenance; during backup/restore).
- [x] Extend the **real child-process** fault harness across the integrated path (real process termination, never simulated by panics).
- [x] Crash during **index update** — automated test.
- [x] Crash during **projection maintenance** — automated test.
- [x] Crash during **backup/restore** — automated test.
- [x] Recovery invariants: all **committed** transactions survive and **no uncommitted** transaction is visible, across the whole system.
- [x] Indexes and projections are **consistent with source** after recovery.
- [x] Recovery is **idempotent** under repeated crash/recover cycles.
- [x] Written **correctness report** (matrix, invariants, residual gaps).

**Completion criteria** (`PLAN.md` §20.6): every fault point in the matrix has an automated test;
the M3 commit/visibility invariant holds system-wide after recovery; indexes/projections are
consistent with source; recovery is idempotent; the report is written.

> **Status: all five completion criteria are met.** The 9-point matrix is
> [`docs/plans/reports/phase1-p1.2-fault-matrix.md`](docs/plans/reports/phase1-p1.2-fault-matrix.md)
> and the report is
> [`docs/plans/reports/phase1-p1.2-correctness-report.md`](docs/plans/reports/phase1-p1.2-correctness-report.md).
> The integrated harness
> (`crates/redunt-server/tests/faults.rs`, child `integrated_fault_driver`) terminates a real
> process (`abort()`/SIGABRT) on the commit path with a live index, the projection-maintenance
> path, and the backup path, and asserts the invariants after a fresh recovery; the M3
> transaction-layer harness (`crates/redunt-tx/tests/recovery.rs`) covers the WAL/replay/
> checkpoint points. Every point in `FaultPoint::ALL` has an automated test; recovery is
> idempotent and never panics; `make check` is green. P1.2 awaits **explicit acceptance**
> before P1.3.

### P1.3 - Performance and Benchmark Validation

Objective: establish **reproducible benchmark evidence** for the single-node system, completing the
benchmark report (`PLAN.md` §12). Scope: close the pending cells in
`docs/plans/benchmarks/results.md` (`PLAN.md` §20.7).

- [x] **Exp4** — incremental maintenance vs recompute, fan-out, lag.
- [x] **Exp5** — query-backed (`QUERY MIMIC`) fields at ≥1M children.
- [x] **Exp6 / REC-5** — core scaling.
- [x] **Exp7 / REC-3** — partition count and hashing spread.
- [x] **REC-4** — UUIDv7 storage + hotspot behaviour.
- [x] **REC-6** — record-format reference evaluation.
- [x] Larger tiers (100k / 1M / 10M) where feasible.
- [x] Reproducibility metadata recorded for every number (dataset, hardware, OS, Rust version, dependency revisions, configuration).
- [x] Percentiles (p50/p95/p99/max) and throughput reported.
- [x] Fill the Exp4–Exp7 cells in `results.md`; update `conclusions.md`.
- [x] `methodology.md` + `environment.md` fully describe how to reproduce every recorded number.

**Completion criteria** (`PLAN.md` §20.7): every §12.1 dimension has a measured value or an
**explicit, justified** N/A; Exp4–Exp7 filled and `conclusions.md` updated; reproduction fully
documented; **no number fabricated or estimated**.

> **Status: all completion criteria are met; the larger tiers are explicit, justified N/A.**
> Five new `harness = false` benches were added under `crates/redunt-bench/benches/`
> (`projections.rs`=Exp4, `query_mimic.rs`=Exp5, `scaling.rs`=Exp6/REC-5, `partitioning.rs`=Exp7/
> REC-3/REC-4, and `record_format.rs`=REC-6) and every one was run, producing measured
> reduced-tier results now recorded in `results.md` §3.3 and §7–§11 under
> `ENV-ID env-phase1-2026-12-17-a` (raw outputs in `docs/plans/benchmarks/raw/*-p1.3-2026-12-17.txt`).
> The larger 100k/1M/10M tiers are marked **N/A (not run)** with the reason (shared 2-vCPU /
> 3.8 GiB guest, ≈2.1 GiB free disk) — never estimated. All heavy-tier datasets are config-gated
> behind `redunt_bench::tiers::pick` (`REDUNT_BENCH_TIER=full` / `REDUNT_BENCH_FULL=1`); the
> reduced tier is the default and the two differ **only** in input size. Reproducibility metadata
> (host, toolchain, dependencies, commands, tier gate, seed) is in `environment.md` §5 and
> `results.md` §12.1. `conclusions.md` now records findings **F1–F12** and flips the Exp4–Exp7 /
> REC-3 / REC-4 / REC-6 gating rows to measured/partial. Re-validated by `make check` (green).
> P1.3 awaits **explicit acceptance** before P1.4.

### P1.4 - Production Operations and Security Hardening

Objective: harden the single-node process for production-like operations and security
(`PLAN.md` §20.8).

- [x] Structured **`tracing`** logs emitted and observable (the configuration knobs already exist). **(P1.4b)** — `redunt-server/src/logging.rs` installs a `tracing-subscriber` (text/NDJSON via `REDUNT_LOG_FORMAT`, filter via `REDUNT_LOG`/`RUST_LOG`) from the binary's `main`; the runtime and shards emit structured events. Covered by `tests/logging.rs`.
- [x] Remaining **§8 recovery metrics** — `wal_bytes_replayed`, `frames_replayed`, `checkpoint_lsn` — emitted by extending the WAL replay API. **(P1.4a)** — the WAL replay API now exposes them and the server seeds them from real replay state.
- [x] **Wire authentication** (real implementation, not a placeholder). **(P1.4c)** — real HMAC-SHA256 challenge-response handshake (`redunt-server/src/auth.rs` + wire kinds); the shared secret never crosses the wire; per-connection, constant-time verification; RustCrypto primitives only. Covered by `redunt-server/tests/auth.rs` and the CLI hardened-server test.
- [x] **Wire TLS** (real implementation, not a placeholder). **(P1.4d)** — real `rustls` server/client configuration built from PEM files (`redunt-server/src/tls.rs`); the server wraps each accepted socket in a TLS stream *before* the auth handshake (plaintext stays the default), and the CLI verifies the server via `--tls-ca`/`REDUNT_TLS_CA`. The length-prefixed wire and auth code run unchanged over the encrypted stream. Covered by `redunt-server/tests/tls.rs` and the CLI TLS test.
- [x] **Connection pooling**. **(P1.4e)** — a bounded, grow-on-demand pool (`redunt-server/src/pool.rs`) replaces the one-thread-per-connection accept loop: at most `REDUNT_MAX_CONNECTIONS` (default 64) connections are served at once and at most `REDUNT_CONNECTION_BACKLOG` wait in a bounded queue (a full backlog blocks the accept loop), so load cannot spawn unbounded threads. Worker threads are created only when every worker is busy and the cap is not reached, and live pool state is published as `redunt_connections_*` metrics. Covered by `redunt-server/src/pool.rs` unit tests and `redunt-server/tests/pool.rs`.
- [x] Hardened configuration. **(P1.4f)** — `redunt-server/src/config.rs` now layers three sources, lowest precedence first: **defaults** → an optional JSON **file** (`REDUNT_CONFIG`, deserialized into a partial schema with `deny_unknown_fields`, so a typo fails startup instead of being ignored) → the **environment** (`DEV_*`/`REDUNT_*` overrides). The merge is validated (a zero where a positive count is required is an error); only non-secret knobs live in the file, and credentials/key paths stay in the environment. Covered by `config.rs` unit tests (partial file, on-disk file, unknown key, missing file, zero-in-file) plus the existing `new(...)`/`from_env()` callers.
- [x] Operator **runbook** (startup, inspection, backup/restore, failure handling). **(P1.4g)** — `docs/runbook.md` documents build/run, the layered configuration (file keys + environment), authentication and TLS, the CLI inspection surface and the metrics to watch, the local backup/restore procedure, crash/readiness/log failure handling, a troubleshooting table, and references — every command and metric named is a real one.
- [x] Operationalized backup/restore, verified by a test. **(P1.4g)** — `redunt-server/tests/backup.rs` seeds a real `Shard` (rows, an `Ordered` secondary index, a materialized projection), snapshots it with `backup_dir`, restores with `restore_dir` into a fresh directory, and asserts byte-for-byte parity plus that the restored database is actually usable (point lookups hit the index; the projection is `READY` with zero pending changes). A second test pins the snapshot semantics: writes after the backup are absent from the restore, committed rows remain.

**Status.** P1.4 is **in progress**; sub-phases **P1.4a (recovery metrics)**, **P1.4b (structured
tracing logs)**, **P1.4c (wire authentication)**, **P1.4d (wire TLS)**, **P1.4e (connection
pooling)**, **P1.4f (hardened configuration)** and **P1.4g (operator runbook + operationalized
backup/restore)** are implemented and re-validated by `make check` (green). P1.4 awaits **explicit
acceptance** before P1.5.

**Completion criteria** (`PLAN.md` §20.8): WS10 acceptance holds with tracing included (metrics
scrapeable, health/readiness real, lag/placement inspectable, backup/restore tested); the wire is
**authenticated and encrypted**; structured logs are emitted; the runbook is written.

### P1.5 - Actual Distributed Execution

Objective: implement **actual** multi-node execution by wiring partitioning, the cluster control
plane, and real replication into the server's request path (`PLAN.md` §20.9).

- [x] **Node transport** (multi-node messaging). **(P1.5a)** — a new `redunt-server/src/node.rs` module: a synchronous, node-to-node RPC (`NodeRequest`/`NodeReply`) framed with the same `len || crc32 || body` header as the client wire (reusing `protocol`'s framing helpers, so there is one framing implementation). A `NodeListener` serves each peer connection on a dedicated thread (the peer set is the bounded cluster membership), and a `NodeClient` reuses one connection per peer. Consistent with ADR-008 the transport is synchronous (no async runtime). `Forward` carries an **opaque** payload, so the transport is independent of the client message set. Covered by `node.rs` unit tests (frame round-trip, wrong-side rejection, real-socket ping/forward) and `tests/node_transport.rs` (concurrent clients + a 200 KiB payload spanning many reads).
- [x] **VP-based cross-node routing** in the server request path. **(P1.5b)** — a new `redunt-server/src/cluster.rs` wires the M7 routing substrate (`redunt_partition`) into the running server: a per-table request's **table name is the partition key**, mapped to a fixed virtual partition (`hash % vp_count`, never `% node_count`) whose owner is chosen by rendezvous placement over the member set `{self} ∪ peers`. When the owner is the local node the request is served on the shard fast path (`Shards::execute`); when it is a peer the request is forwarded over the node transport and the peer's reply is returned unchanged. Forwarding is **loop-free**: the peer executes a forwarded request **locally** (it never re-routes it), so a request hops at most once. `ClusterConfig` (in `config.rs`) carries `node_id`/`node_bind`/`peers`/`replication_factor` with file (`node_id`/`node_bind`/`peers`/`replication_factor`) and env (`REDUNT_NODE_ID`/`REDUNT_NODE_BIND`/`REDUNT_PEERS`/`REDUNT_REPLICATION_FACTOR`) layers and validation (rejecting a zero RF, a self-peer, and duplicate peer ids). The default is a **single-node cluster** (no peers, no node listener), so every existing caller is unchanged. Covered by `cluster.rs` unit tests (single-node ownership; owners match an independent key → VP → owner computation; a forward to an unconfigured peer is a typed error), `runtime.rs` tests, and `tests/cluster_routing.rs` (two real servers on loopback; a request for a peer-owned table is forwarded and answered, and routing really splits the tables across the two nodes).
- [x] **Control plane drives live placement and rebalancing** from the immutable map snapshot. **(P1.5c)** — `redunt-server` now depends on `redunt-cluster`, and `crate::cluster::Cluster` builds a `redunt_cluster::ControlPlane` from the configured membership (each member in its own failure domain) instead of computing placement directly. The hot path reads only the control plane's immutable map snapshot (`ControlPlane::view`) through a `redunt_partition::Router`: `Cluster::owner_of` never contacts the control plane, so it stays **off the write path**. A membership change is planned (`Cluster::plan_join`/`plan_leave`) and driven to completion by `Cluster::rebalance`, which runs every VP migration through its ordered lifecycle (snapshot → catch-up → epoch bump → activate → retire), installs the target map in the control plane, has the router adopt the **strictly-newer** snapshot, and drops the peer links of departed members. `Cluster::refresh` is the seam through which an externally-streamed newer snapshot is adopted; a same-or-older snapshot is ignored, so routing can never roll backwards, and a relocated VP's old owner is fenced by its bumped ownership epoch. Covered by `cluster.rs` unit tests (control-plane placement with domain-spread replicas; leaving a member re-routes its tables and fences the ex-owner's epoch; a stale snapshot is ignored and a newer one is adopted).
- [x] **Replication via an established consensus library**, replacing the M8 simulator. **(P1.5d)** — a new `redunt-replica/src/consensus.rs` drives the **established `raft` crate** (`etcd-io/raft`, a.k.a. raft-rs — the synchronous state machine behind TiKV), chosen over OpenRaft precisely because it has **no async runtime anywhere in its API** (ADR-008); ReduntDB never implements Raft itself (`replication.md` §10). `RaftGroup` owns one partition's group — one `raft::RawNode<MemStorage>` per replica — and drives it **synchronously and deterministically** through a `pump`/`drain` loop that feeds each replica its `Ready` (send messages, apply a snapshot, apply committed entries, persist the log + hard state, then `advance`/`advance_apply`) and routes messages in-process, so a scenario replays identically with no wall-clock timing:
  - [x] **per-partition Raft groups** — one independent group per partition (`RaftGroup::bootstrap`);
  - [x] **quorum writes** — a write is `Commit::Committed` only once a majority acknowledged it, and honestly `Commit::Pending` below quorum (not durable);
  - [x] **leader-based writes** — `propose` goes through the elected leader; `propose_on` rejects a non-leader with the typed `NotLeader` error;
  - [x] **follower reads with reported lag** — `follower_read` serves the library's applied index and reports the lag behind the commit index (never overstating freshness);
  - [x] **log compaction + snapshot transfer** — `compact` discards the applied prefix; a displaced replica is caught up by a leader-shipped snapshot when the prefix it needs is gone;
  - [x] **membership change** — `add_node`/`remove_node` propose and apply a configuration change.
  Covered by 10 `consensus.rs` unit tests (leader election and group formation; quorum commit + replication to every replica; leader-only writes; below-quorum stays pending; follower-read lag; leader failover preserving committed data; snapshot catch-up after compaction; add-then-remove voter; compaction-beyond-commit rejected).
- [x] Colocated single-partition writes remain the fast path. — the local shard path (`P1.5b`) is unchanged; the Raft integration is a feasibility module, not on the request path.
- [x] **No custom Raft** (`replication.md` §10); **no distributed transactions** (still deferred, ADR-005). — the real path *drives* `etcd-io/raft`; no bespoke protocol, and no 2PC was introduced.

**Status.** P1.5 sub-phases **P1.5a (node transport)**, **P1.5b (VP-based cross-node routing in the
request path)**, **P1.5c (control plane drives live placement and rebalancing from the immutable map
snapshot)** and **P1.5d (replication via the established `etcd-io/raft` consensus library, replacing
the M8 simulator)** are implemented and re-validated by `make check` (green). P1.5 awaits **explicit
acceptance** before P1.6.

**Completion criteria** (`PLAN.md` §20.9; WS7 + WS8 + WS9 acceptance met in the **running**
multi-node process): quorum (2/3) durability surviving one replica loss; leader failover with no
committed-data loss; snapshot-then-incremental replica catch-up; no single global consensus group;
failure-domain-spread placement with safe migration (snapshot → catch-up → epoch bump → activate →
retire); routing never `hash % node_count`, stale owners fenced by epoch; control plane off the
write path.

### P1.6 - Distributed Correctness, Recovery and Scalability Validation

Objective: validate consistency, replication, and recovery across the cluster (`PLAN.md` §20.10).

- [x] **Real multi-node test harness** (no mocks). **P1.6a.** A test-only `cluster_node`
  binary (`crates/redunt-server/src/bin/cluster_node.rs`) boots one real `redunt-server`
  process (its own client wire listener **and** its own node-to-node transport) from CLI args,
  prints `LISTENING <addr>` once both ports are live, and serves until killed.
  `crates/redunt-server/tests/distributed.rs` drives a cluster of these **real processes** over
  loopback TCP with **no in-process shortcut**: it owns each child so a test can `SIGKILL` one
  and restart it on the same node-transport address over the same data directory. First
  scenarios: a three-node cluster boots/listens/serves; per-table requests route across the
  real nodes (host sets are pairwise disjoint and cover every table, and node 1 does not own
  everything, so forwarding really happened) and every row reads back through every node
  (local or forwarded); and a crashed node restarts with its committed rows intact — while it is
  down its partitions are **unavailable** through the survivors (never served from a stale
  second copy — ownership is exclusive and fenced), and after restart its host set and every
  committed row are intact and a survivor reconnects to it.
- [x] **Cluster-scale fault injection.** **P1.6b.** The harness interposes a **controllable,
  transparent per-link TCP relay** between every directed pair of nodes (no mock of the system
  under test — while enabled it forwards every byte unchanged) so a *cut* genuinely severs the
  live sockets and refuses new ones while the node processes stay up, modelling a real network
  partition distinctly from a crash. Scenarios in `distributed.rs`: **node crash** (a crashed
  owner's tables are unavailable through any survivor — never a stale second copy — and the
  process restarts over the same data dir with its placement and committed rows intact);
  **network partition** (a live-but-unreachable owner serves only its own tables and the cluster
  reconverges when the link heals); **split-brain** (a `{1} | {2,3}` split serves each table on
  exactly one side and no other — no double-serve); **rolling restart** (every node restarted in
  turn keeps its placement and loses no committed row); and **majority loss** (two of three nodes
  down loses no committed data once they return).
- [x] **Validate advertised read consistency.** **P1.6c.** `crates/redunt-replica/tests/
  read_consistency.rs` checks the three advertised read modes against a live `RaftGroup` (the
  real `etcd-io/raft` path, not the M8 simulator): **linearizable leader reads** observe every
  prior commit (after each quorum-acked write the leader is at the group's committed index and
  serves the just-committed command) and never observe an uncommitted (below-quorum `Pending`)
  write; **lease reads** are linearizable in steady state (same committed view, term/leader
  unmoved); **bounded-stale follower reads** never overstate freshness — the reported index is
  exactly the replica's own applied index, the reported lag is the true distance to the group's
  committed index, the index is always ≤ the group commit, and a `Consistency::BoundedStale`
  caller accepts only within its bound; a leader failover loses no committed data (the
  successor's strong read still observes the whole committed prefix), plus a proptest over
  RF-3..5 groups asserting the never-overstate invariant.
- [x] **Recovery and rebalance convergence under load.** **P1.6d.** `crates/redunt-cluster/tests/
  rebalance_convergence.rs` drives membership changes at the control-plane/router boundary the
  server uses: a rebalance plans inertly (the live map is untouched, every migration starts at
  `Snapshot`) and installs only at the atomic `EpochBump` cut-over, fencing every old owner; the
  write path keeps routing from its cached snapshot and adopts a new map only when pushed, never
  rolling back to an older epoch; a rebalance driven **concurrently with a live load** (routing
  keys through the held map) converges and the load never observes an invalid route; and a
  sequence of joins/leaves (including a leave-then-rejoin recovery) converges every turn with no
  VP — and so no record — lost or split (`vp_count` and every VP's records invariant), landing on
  a **fixed point** whose placement is a function of the final membership only.
- [x] **Cluster-wide backup/restore.** **P1.6e.** `distributed.rs` captures a whole running
  cluster and recovers it: every node process is crashed (`crash_all`), each node's real data
  directory is archived with the `redunt-ops` backup container (`backup_dir`, one
  `node{id}.redunt` per node), each archive is restored into a **fresh** data directory
  (`restore_dir`), and every node is restarted on that replacement directory. The scenario then
  asserts each node hosts exactly the tables it hosted before and that every committed row reads
  back through every node — so a cluster-wide restore is a real disaster-recovery round trip, not
  an in-memory copy.
- [x] **Scale / load validation.** **P1.6f.** `distributed.rs` boots a **five-node** cluster
  and serves a **concurrent, multi-connection** workload: four writer threads, each through a
  distinct gateway, create disjoint table ranges and insert rows, while two reader threads
  continuously re-read every row committed so far through a gateway and assert each still serves
  its exact value. After the writers finish, the scenario asserts every write was acknowledged and
  committed (`rows.len() == TOTAL`), placement covers every table exactly once and spreads across
  the member set (the load really fanned out over the larger cluster), and every committed row is
  durable and reachable through **every** node — so concurrent load on a larger cluster loses no
  acknowledged write and never makes a committed row unreadable.
- [x] Encode the consistency/durability **contract as tests** (`redunt-replica` `contract.rs`); every failure mode has a test.
  **P1.6g.** `crates/redunt-replica/tests/contract.rs` enforces every field of the encoded
  `ConsistencyContract` against the **real** `RaftGroup` (`etcd-io/raft`, not the M8 simulator), so
  the published contract cannot drift from behaviour. Each failure mode has a test: **quorum &
  tolerance** (a commit needs a majority, exactly `tolerates_replica_failures` followers may be lost
  and still commit, one more loss leaves the write `Pending` with the commit index unmoved);
  **durability through replica loss** (a committed prefix survives a follower loss and the loser
  catches up to the commit index on revive); **no last-write-wins on leader failure** (losing the
  leader makes writes fail with `Error::NoLeader` until an election, then commit resumes);
  **leader-only writes** (a non-leader is rejected with `Error::NotLeader`); **per-partition
  independence** (failing over one VP's group leaves a sibling VP's term/commit/leader untouched,
  and one group below quorum cannot commit while another still does — no global consensus group,
  no 2PC); and **the published contract** (`phase1_default()`'s numbers equal the computed
  `quorum`/`tolerated_replica_failures`, matching `describe()`).
- [x] Written **distributed-correctness report** (scenarios, checked invariants, residual risks).
  **P1.6h.** The report is
  [`docs/plans/reports/phase1-p1.6-distributed-correctness-report.md`](docs/plans/reports/phase1-p1.6-distributed-correctness-report.md):
  it records the twelve failure scenarios, the invariants each one checks and the automated test
  that asserts it, the evidence suites, a trace of the four completion gates, and the honest
  residual risks.

**Completion criteria** (`PLAN.md` §20.10): defined failure scenarios complete with **no
committed-data loss** and **no split-brain** (ownership fencing verified); reads satisfy their
advertised consistency with follower reads never overstating freshness; recovery/rebalancing
converge under load without data loss; the report is written.

> **Status: all four completion gates are met.** The real multi-node harness (no mocks) is the
> test-only `cluster_node` binary plus
> [`crates/redunt-server/tests/distributed.rs`](crates/redunt-server/tests/distributed.rs) (9
> tests: boot/routing, node crash+restart, network partition, split-brain, rolling restart,
> majority loss, cluster-wide backup/restore, five-node concurrent load); advertised read
> consistency is validated against a live `RaftGroup` in
> [`crates/redunt-replica/tests/read_consistency.rs`](crates/redunt-replica/tests/read_consistency.rs)
> (7 tests); recovery/rebalance convergence under load is validated in
> [`crates/redunt-cluster/tests/rebalance_convergence.rs`](crates/redunt-cluster/tests/rebalance_convergence.rs)
> (4 tests); and the encoded consistency/durability contract is enforced against the real
> `RaftGroup` in
> [`crates/redunt-replica/tests/contract.rs`](crates/redunt-replica/tests/contract.rs) (7 tests).
> The report is
> [`docs/plans/reports/phase1-p1.6-distributed-correctness-report.md`](docs/plans/reports/phase1-p1.6-distributed-correctness-report.md).
> `make check` is green. P1.6 awaits **explicit acceptance**.

> Cross-references: `PLAN.md` §20 (roadmap + gates + permanent rules) ·
> `docs/plans/architecture/phase-1-roadmap.md` (WS1–WS10 acceptance criteria) ·
> `.checkpoint.md` (exact current position + stop conditions).

## I. Phase 2 work inventory — IN PROGRESS (P2.1–P2.6)

Phase 2 (`PLAN.md` §21) hardens the **guarantees** of the Phase 1 result rather than adding
features. Milestones run **P2.1 → P2.2 → P2.3 → P2.4 → P2.5 → P2.6**; each begins only after the
previous one's completion gate is satisfied and **explicitly accepted** (`PLAN.md` §21.6).

**Claim policy.** A sub-item is checked only when the behaviour is implemented against real
storage / real processes and covered by the tests named in the item. A milestone is **not**
accepted because `make check` is green.

### P2.1 - Durable Consensus and Distributed Recovery

Objective: eliminate the in-memory Raft persistence limitation and establish a durable consensus
implementation integrated with ReduntDB's actual storage and transaction lifecycle.

- [x] **P2.1.1 Persistence-architecture audit.** Inspect `crates/redunt-replica/src/consensus.rs`,
  `redunt-storage`, `redunt-tx` (WAL), snapshot/recovery code, node transport, and partition
  ownership; produce a concrete persistence architecture identifying where the Raft log, hard
  state, commit index, applied index, snapshot metadata and contents, and membership configuration
  live, how log truncation is coordinated with snapshots, how recovery reconstructs consensus
  state, and how a restarted node rejoins its partition group — and explicitly identify any
  mismatch between the consensus log and the database WAL.
- [x] **P2.1.2 Durable Raft storage.** A real persistent `raft::storage::Storage` backend
  (log entries, hard state, term, vote, commit index, snapshot metadata + contents, membership
  configuration, applied index) that persists state before acknowledging the corresponding
  durability condition, preserves Raft's required persistence ordering, handles partial writes,
  truncated records, invalid checksums, unsupported format versions, and interrupted writes, and
  never silently truncates or unsafely reuses the log. `MemStorage` remains only in isolated tests.
- [x] **P2.1.3 Consensus and application-state ordering.** Define and enforce the ordering
  proposal → log persistence → quorum replication → commit advancement → state-machine application
  → database transaction application → client acknowledgement, correctly handling failed
  persistence, failed replication, leader changes, repeated proposals, interrupted application,
  duplicate application attempts, and recovery after commit-before-application; application is
  idempotent.
- [x] **P2.1.4 Snapshot and compaction integration.** Durable snapshot creation from a consistent
  application state, metadata validation, persistence, installation, transfer between nodes,
  recovery from a snapshot plus subsequent log entries, checksum validation, version compatibility,
  and safe log compaction that never discards entries still required for recovery.
- [x] **P2.1.5 Node restart and rejoining.** Real restart recovery tested for leader restart,
  follower restart, multiple follower restarts, restart after a committed write, after an
  uncommitted proposal, during snapshot creation, during snapshot installation, during log
  compaction, after leadership transfer, and after membership changes — verifying a restarted node
  cannot serve stale data as current and stale leadership/ownership cannot authorize writes.
- [x] **P2.1.6 Durability contract.** An explicit written contract per acknowledgement mode:
  required persistence operations, required quorum, required replica state, failure scenarios
  covered and not covered, recovery expectations, and data-loss boundaries — distinguishing
  process-crash from machine-crash and power-loss durability, and claiming nothing untested.
- [x] **P2.1.7 Fault-injection validation.** Extend the real multi-node harness to inject failures
  before/during/after log append, before/during replication, after quorum acknowledgement,
  before/after commit advancement, before/during/after application, before client acknowledgement,
  and during snapshot persistence/installation/compaction; verify committed writes survive
  supported failures, uncommitted writes are never exposed as committed, recovered nodes converge,
  no two leaders commit conflicting histories, applied state matches committed state, and recovery
  is repeatable — using real child processes and real persistent storage.

**Status.** **P2.1.1–P2.1.7 implemented, tested and gate-green — awaiting explicit acceptance.**
The durable consensus path is a real persistent `raft::storage::Storage` backend (`RaftStore`: a
CRC-framed append-only log, an atomically-rewritten hard-state file, and atomically-rewritten
snapshots under `<root>/<vp>/node-<id>/`), the consensus ↔ application-state ordering is enforced
with every persistence call `?`-propagated, log compaction + snapshot install follow the fixed
`snapshot → log → state` ordering, a restarted node rebuilds consensus and applied state from disk,
the per-acknowledgement-mode durability contract is written
([`phase-2-durability-contract.md`](docs/plans/architecture/phase-2-durability-contract.md)), and
`crates/redunt-replica/tests/raft_faults.rs` injects a real child-process `SIGABRT` at each Raft
boundary (before/during/after append, before replicate, after hard-state persist, before/after
commit-persist, before/after apply, before client ack, before/after snapshot persist) and verifies
committed writes survive, uncommitted writes are never reported committed, recovered nodes
converge, applied state matches committed state, and recovery is repeatable. `make check` is green.
P2.1 is **not** accepted because `make check` is green; the milestone report is
[`docs/plans/reports/phase2-p2.1-durable-consensus-report.md`](docs/plans/reports/phase2-p2.1-durable-consensus-report.md).

### P2.2 - Storage Lifecycle and Version Reclamation

Not started.

### P2.3 - Distributed Operations and Control Plane

Not started.

### P2.4 - Distributed Resilience and Performance Validation

Not started.

### P2.5 - Advanced Transaction Capabilities

Not started.

### P2.6 - Data Access and Adaptive Partitioning

Not started.

> Cross-references: `PLAN.md` §21 (Phase 2 roadmap + gates + phase-based PR policy) ·
> `docs/plans/architecture/reduntdb-overview.md` (canonical decisions) ·
> `.checkpoint.md` (exact current position + stop conditions).
