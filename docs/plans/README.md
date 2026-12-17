# ReduntDB — Plans (Phase 0 index & master plan)

> Status: Phase 0 — documentation. This is the **index and master plan** for everything
> ReduntDB decides for itself. It ties `PLAN.md` (the Phase 0 specification) to the design
> documents in this directory and to the reference-system research in
> [`../inspirations/`](../inspirations/).
>
> Canonical decisions live in
> [`architecture/reduntdb-overview.md`](./architecture/reduntdb-overview.md); where any
> document here disagrees with it, the overview wins.

---

## 1. How the documentation is organized

There are exactly **two tiers** under `docs/`:

| Tier | Directory | Contains | Nature |
|------|-----------|----------|--------|
| **Inspirations** | [`docs/inspirations/`](../inspirations/) | Deep-dives into the databases `PLAN.md` names, a storage-engine comparison, and the cross-system [`feature-analysis-matrix.md`](../inspirations/feature-analysis-matrix.md) | **Reference material** — not our design |
| **Plans** | [`docs/plans/`](./) (this directory) | Architecture spec, ADRs, experiment designs, benchmarks, and the Phase 1 roadmap | **ReduntDB's own design** — our plan |

The inspirations *feed* the plans: every Adopt / Adapt / Avoid / Defer verdict is argued in
[`feature-analysis-matrix.md`](../inspirations/feature-analysis-matrix.md) (Parts A–D), and
lands as a decision in this directory.

---

## 2. `PLAN.md` §17 deliverables → where each lives

`PLAN.md` §17 requires six deliverables (A–F). Their mapping and status:

| Deliverable | `PLAN.md` §17 asks for | Where it lives | Status |
|-------------|------------------------|----------------|--------|
| **A — Research Report** | Comparison of existing databases and their internals; best concepts to adopt | [`../inspirations/`](../inspirations/) (19 systems + comparison) + [`feature-analysis-matrix.md`](../inspirations/feature-analysis-matrix.md) | Done |
| **B — Architecture Specification** | Coherent architecture across data model, record format, storage, indexing, transactions, projections, query execution, partitioning, replication, concurrency, recovery | [`architecture/`](./architecture/) | Done |
| **C — Rust Prototypes** | Working sample implementations of the highest-risk concepts | Design: [`experiments/`](./experiments/). **Code: not started** (docs-only directive) | Design done · Code pending |
| **D — Benchmark Report** | Actual measurements with reproducible instructions | [`benchmarks/`](./benchmarks/) | Methodology done · **Results pending real runs** |
| **E — Architecture Decision Records** | Each major decision with alternatives, trade-offs, confidence | [`decisions/`](./decisions/) (ADR-001..008) | Done |
| **F — Phase 1 Roadmap** | Practical roadmap from prototypes to the first functional ReduntDB | [`architecture/phase-1-roadmap.md`](./architecture/phase-1-roadmap.md) | Done |

> **No fabricated results.** Per `PLAN.md` §16 and the Phase 0 rules, benchmark numbers are
> recorded only from real runs; `benchmarks/results.md` and `benchmarks/conclusions.md`
> intentionally remain empty until measurements exist.

---

## 3. Architecture specification index (Deliverable B)

| Document | Scope |
|----------|-------|
| [`architecture/reduntdb-overview.md`](./architecture/reduntdb-overview.md) | **Canonical** summary + ADR index. Start here. |
| [`architecture/data-model.md`](./architecture/data-model.md) | Flat records, typed fields, bounded JSON, schema evolution |
| [`architecture/record-format.md`](./architecture/record-format.md) | Compact binary encoding + CRC32 (ADR-003) |
| [`architecture/storage-engine.md`](./architecture/storage-engine.md) | `StorageEngine` trait + redb substrate (ADR-001) |
| [`architecture/indexing.md`](./architecture/indexing.md) | Independent hash/ordered indexes, canonical `IndexKey` (ADR-004) |
| [`architecture/transaction-model.md`](./architecture/transaction-model.md) | MVCC + WAL + OCC → snapshot isolation (ADR-005) |
| [`architecture/projection-engine.md`](./architecture/projection-engine.md) | **The defining feature** — declarative, incrementally maintained read models (ADR-006) |
| [`architecture/query-execution.md`](./architecture/query-execution.md) | Non-JOIN-first query surface + query-backed fields |
| [`architecture/partitioning.md`](./architecture/partitioning.md) | Virtual partitions, stable hashing, ownership epochs (ADR-007) |
| [`architecture/distributed-architecture.md`](./architecture/distributed-architecture.md) | Data plane vs control plane, placement, rebalancing |
| [`architecture/replication.md`](./architecture/replication.md) | Per-partition Raft groups (RF=3), quorum, follower reads |
| [`architecture/recovery.md`](./architecture/recovery.md) | WAL replay, torn-tail truncation, replica catch-up |
| [`architecture/rust-architecture.md`](./architecture/rust-architecture.md) | Crates, shard-per-core runtime, sync/async boundary (ADR-008) |
| [`architecture/phase-1-roadmap.md`](./architecture/phase-1-roadmap.md) | **Deliverable F** — WS1–WS10, milestones, risks |

---

## 4. Canonical decisions (Deliverable E)

Summary; the authoritative table with rationale is in
[`architecture/reduntdb-overview.md` §3](./architecture/reduntdb-overview.md).

| ADR | Decision | Recommendation | Status |
|-----|----------|----------------|--------|
| [ADR-001](./decisions/ADR-001-storage-engine.md) | Storage engine | Pluggable `StorageEngine` trait; Phase 1 substrate = redb (RocksDB / custom LSM evaluated) | Provisional |
| [ADR-002](./decisions/ADR-002-record-identifiers.md) | Record identifiers | UUIDv7 | Final (Phase 1) |
| [ADR-003](./decisions/ADR-003-record-format.md) | Record format | Compact binary + CRC32; JSON as a bounded field type | Provisional |
| [ADR-004](./decisions/ADR-004-indexing.md) | Indexing | Modular `Index` trait; hash + ordered over canonical `IndexKey` | Provisional |
| [ADR-005](./decisions/ADR-005-transaction-model.md) | Transaction model | MVCC + WAL + OCC → snapshot isolation (single node first) | Provisional |
| [ADR-006](./decisions/ADR-006-projection-engine.md) | Projection engine | Declarative + incremental; ATOMIC/ASYNC/DEFERRED sync | Provisional |
| [ADR-007](./decisions/ADR-007-partitioning.md) | Partitioning | Virtual partitions + stable hashing + ownership epochs | Provisional |
| [ADR-008](./decisions/ADR-008-concurrency-model.md) | Concurrency | Shard-per-core, shared-nothing; async only at the boundary | Provisional |

---

## 5. Experiments (Deliverable C — design portion)

Eight designs covering the highest-risk concepts; code is gated behind approval.

| # | Experiment | Design | Validates |
|---|------------|--------|-----------|
| 1 | Record storage | [`experiments/record-storage.md`](./experiments/record-storage.md) | Record codec + substrate fit |
| 2 | Indexing | [`experiments/indexing.md`](./experiments/indexing.md) | Hash/ordered/composite index behavior |
| 3 | Transactions | [`experiments/transactions.md`](./experiments/transactions.md) | WAL, atomic batches, OCC, recovery |
| 4 | Projections | [`experiments/projections.md`](./experiments/projections.md) | Backfill + incremental maintenance + recovery |
| 5 | Query-backed fields | [`experiments/query-mimic.md`](./experiments/query-mimic.md) | On-demand large-collection access |
| 6 | Concurrency | [`experiments/concurrency.md`](./experiments/concurrency.md) | Shard-per-core scaling, bounded queues |
| 7 | Partitioning | [`experiments/partitioning.md`](./experiments/partitioning.md) | VP routing, migration, epochs |
| 8 | Replication | [`experiments/replication.md`](./experiments/replication.md) | WAL shipping, Raft fit, snapshots |

---

## 6. Benchmarks (Deliverable D — methodology portion)

| Document | Scope |
|----------|-------|
| [`benchmarks/methodology.md`](./benchmarks/methodology.md) | How measurements will be taken |
| [`benchmarks/environment.md`](./benchmarks/environment.md) | Hardware/software baseline |
| [`benchmarks/results.md`](./benchmarks/results.md) | **Empty by design** until real runs exist |
| [`benchmarks/conclusions.md`](./benchmarks/conclusions.md) | **Empty by design** until real runs exist |

---

## 7. From inspiration to decision

Each reference system contributed specific mechanisms. The complete, piece-by-piece
inventory (every mechanism in every system, with a ReduntDB verdict and the deciding
document) is [`feature-analysis-matrix.md`](../inspirations/feature-analysis-matrix.md)
— Part C is the ReduntDB feature inventory. The cross-cutting origins:

- **Incremental view maintenance** ← Materialize (`differential dataflow`) → ADR-006 /
  [`architecture/projection-engine.md`](./architecture/projection-engine.md).
- **MVCC + snapshot isolation + WAL** ← PostgreSQL / CockroachDB / TiKV →
  ADR-005 / [`architecture/transaction-model.md`](./architecture/transaction-model.md).
- **Shard-per-core, shared-nothing execution** ← ScyllaDB → ADR-008 /
  [`architecture/rust-architecture.md`](./architecture/rust-architecture.md).
- **Per-partition consensus (Raft), no global group** ← TiKV / YugabyteDB / CockroachDB →
  ADR-007 / [`architecture/replication.md`](./architecture/replication.md).
- **Virtual partitions + stable hashing + ownership epochs** ← Dynamo/consistent hashing,
  ScyllaDB vnodes, CockroachDB ranges → ADR-007 /
  [`architecture/partitioning.md`](./architecture/partitioning.md).
- **Flat, self-contained records; no mandatory normalization** ← MongoDB /
  [`../inspirations/mongodb.md`](../inspirations/mongodb.md), contrasted with the
  relational systems → ADR-002, ADR-003.
- **Durable single-node substrate** ← redb / RocksDB / Fjall / sled evaluation →
  ADR-001 / [`../inspirations/storage-engine-comparison.md`](../inspirations/storage-engine-comparison.md).

Full per-system coverage (each system analyzed piece by piece) is tabulated in
[`../../.checkpoint.md`](../../.checkpoint.md).

---

## 8. Reading order

1. [`architecture/reduntdb-overview.md`](./architecture/reduntdb-overview.md) — the canonical design.
2. [`../inspirations/feature-analysis-matrix.md`](../inspirations/feature-analysis-matrix.md) — what we took from whom, and why.
3. [`architecture/projection-engine.md`](./architecture/projection-engine.md) — the defining feature.
4. [`architecture/phase-1-roadmap.md`](./architecture/phase-1-roadmap.md) — how the design becomes a database.
5. [`decisions/`](./decisions/) — the ADRs, for the rationale behind each decision.

---

## 9. Status and next actions

- **Phase 0, documentation stage.** All of A, B, D (methodology), E, F are done; C exists
  as designs only. Rust coding is **not** authorized yet.
- **Next:** review/approve the architecture and ADRs → scaffold the workspace → run the
  eight experiments → populate `benchmarks/results.md` with real measurements.

See [`TASKS.md`](../../TASKS.md) for the outstanding-work inventory and
[`.checkpoint.md`](../../.checkpoint.md) for the current interruption/recovery state.

For a point-in-time completeness and gap analysis against `PLAN.md` §17/§18, see
[`phase-0-status.md`](./phase-0-status.md).
