# ReduntDB — Phase 1 Roadmap (Deliverable F)

> **Status: Phase 0 — plan.** This is `PLAN.md` §17 **Deliverable F**: a practical roadmap
> turning validated prototypes into the first functional ReduntDB. It must remain
> consistent with the canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008). Where it disagrees,
> the overview wins and the disagreement must be raised as a change request.
>
> **Prototypes are stepping stones, not production components** (see §6). Nothing here
> is measured until Phase 0 experiments and the §12 benchmarks produce real numbers.

---

## 1. Purpose and guiding principles

Phase 0 produced research, an architecture, and (planned) prototypes that validate the
highest-risk ideas. Phase 1 **turns those prototypes into a coherent single-node database,
then into a horizontally-scalable one**, without violating the canonical constraints:

- **Single-node first, distributed second.** Validate the local MVCC/WAL/projection model
  before distributing it (ADR-005, `PLAN.md` §14).
- **No custom Raft, no un-compared custom LSM.** Prefer established components (ADR-001,
  ADR-007; `PLAN.md` §11 Exp. 8, §14).
- **Modular monolith** (ADR-008); no microservices; no mandatory network hop between
  query and storage in Phase 1.
- **Correctness over numbers.** Never claim a guarantee not implemented (ADR-005 rule).
- **Always a green `make check`.** Each workstream lands with tests (§16).

**Confidence legend:** ● high · ◐ medium · ○ low (stated per workstream).

---

## 2. Workstream overview

| # | Workstream | Goal | Depends on | Confidence |
|---|------------|------|-----------|-----------|
| WS1 | **Storage foundation** | Durable ordered-KV substrate behind `StorageEngine`; record encode/decode | — | ● |
| WS2 | **Transaction foundation** | WAL + MVCC version chains + OCC → snapshot isolation (single node) | WS1 | ◐ |
| WS3 | **Indexing** | Hash + ordered indexes over canonical `IndexKey`, commit-time maintained | WS1, WS2 | ● |
| WS4 | **Query execution** | Filter/sort/aggregate, keyset pagination, query-backed field execution | WS1, WS3 | ◐ |
| WS5 | **Projection engine** | Declarative projections, lineage, backfill, incremental maintenance, lag | WS1–WS4 | ○ |
| WS6 | **Single-node database** | Assemble WS1–WS5 into one runnable, tested database process | WS1–WS5 | ◐ |
| WS7 | **Distributed partitioning** | Virtual partitions, placement, epochs/fencing, routing | WS6 | ◐ |
| WS8 | **Replication** | Per-partition Raft groups (RF=3), quorum writes, follower reads | WS7 | ○ |
| WS9 | **Cluster management** | Control plane: membership, placement, rebalancing, catalog | WS7, WS8 | ○ |
| WS10 | **Operational tooling** | Config, metrics, health, recovery tooling, CLI, docs | WS6 (→WS9) | ● |

---

## 3. Workstream detail

### WS1 — Storage foundation

| Field | Detail |
|-------|--------|
| **Goal** | A durable, ordered key-value substrate behind a stable `StorageEngine` trait; compact binary record encode/decode (ADR-003); UUIDv7 IDs (ADR-002). |
| **Dependencies** | None (root workstream). Uses Exp. 1 findings. |
| **Deliverables** | `redunt-core` (IDs, `Value`, schema, record codec); `redunt-storage` substrate binding (**redb**, ADR-001); `StorageEngine` trait with a swap boundary; round-trip + fuzz tests. |
| **Acceptance criteria** | (1) Insert/get/update/delete/batch through the trait, durable across clean restart. (2) Record codec is versioned and round-trips fuzzed inputs without loss. (3) The trait boundary has ≥2 implementations in tests (redb + a trivial in-memory engine) proving swap-ability. (4) `make check` green. |
| **Confidence** | ● |

### WS2 — Transaction foundation

| Field | Detail |
|-------|--------|
| **Goal** | WAL + MVCC snapshot version chains + OCC → **snapshot isolation on a single node** (ADR-005). Distributed transactions explicitly out of scope. |
| **Dependencies** | WS1. |
| **Deliverables** | WAL (length-prefixed, CRC-protected frames); commit/abort; crash recovery incl. torn-tail truncation and idempotent replay (see [`recovery.md`](./recovery.md)); version chains with `CommitTs` + tombstones; optimistic conflict detection + retry. |
| **Acceptance criteria** | (1) A crashed process recovers all committed, no uncommitted, transactions (Exp. 3 scenario). (2) A torn tail is detected (CRC/length) and truncated. (3) Concurrent transactions produce snapshot-isolated results; conflicting writers abort+retry. (4) Documented: exactly which guarantees hold (durability, atomicity, isolation) and which do not. |
| **Confidence** | ◐ (single-writer constraint of the substrate is a risk — see §5). |

### WS3 — Indexing

| Field | Detail |
|-------|--------|
| **Goal** | Independent `HashIndex` (equality) and `OrderedIndex` (range + composite prefix scans) over a canonical order-preserving `IndexKey` (ADR-004). |
| **Dependencies** | WS1, WS2. |
| **Deliverables** | `redunt-index`; canonical `IndexKey` encoding (order-preserving, shared by hash + ordered); commit-time index maintenance inside the transaction; index stats hooks. |
| **Acceptance criteria** | (1) Hash equality and ordered comparison agree for all key types (property test). (2) Range + composite-prefix scans return correct ordered results. (3) Index updates are part of the same atomic unit as the record write. (4) Measured indexed-vs-unindexed query delta reported (§12). |
| **Confidence** | ● |

### WS4 — Query execution

| Field | Detail |
|-------|--------|
| **Goal** | Filtering, sorting, aggregation, keyset pagination, limits/timeouts; the non-JOIN-first query surface; **query-backed field** (`QUERY MIMIC`) execution (ADR-006 D). |
| **Dependencies** | WS1, WS3. |
| **Deliverables** | `redunt-query`; SQL parsing (`sqlparser`, else `pest` — **verify**); execution over indexes; a query-backed resolver with filters/sort/keyset/limits/timeouts; snapshot-aware reads. |
| **Acceptance criteria** | (1) `SELECT ... WHERE ... ORDER BY ... LIMIT` plans via the appropriate index, not a full scan, when an index exists. (2) Keyset pagination is stable and bounded. (3) Query-backed retrieval over ≥1M children returns the first/next/random pages within configured limits (Exp. 5). (4) Queries never embed a child collection. |
| **Confidence** | ◐ (planner scope is deliberately small; no JOIN-first plans). |

### WS5 — Projection engine

| Field | Detail |
|-------|--------|
| **Goal** | Declarative projections with column lineage, backfill, **incremental** maintenance, sync modes ATOMIC/ASYNC/DEFERRED, and lag tracking (ADR-006). *The defining feature.* |
| **Dependencies** | WS1–WS4. Uses Exp. 4 findings. |
| **Deliverables** | `redunt-projection`; dependency registry + lineage metadata; initial backfill; incremental change pipeline (commit log → change event → affected resolver → incremental update → projection indexes); computed aggregates; delete/tombstone propagation; lag metadata. |
| **Acceptance criteria** | (1) Exp. 4 scenario passes end-to-end (insert user/order/items → build projection → update source → only affected fields recomputed → delete → aggregates updated → crash → recover correct). (2) A single source field update triggers **no** full-projection recompute. (3) Each sync mode has a documented guarantee; stale is never reported as fresh. (4) Lag metadata is exposed and correct. |
| **Confidence** | ○ (highest risk: incremental correctness, high fan-out, backfill-vs-live-writes). |

### WS6 — Single-node database

| Field | Detail |
|-------|--------|
| **Goal** | Assemble WS1–WS5 into one runnable, tested database process with a wire protocol and shard-per-core runtime (ADR-008). |
| **Dependencies** | WS1–WS5. |
| **Deliverables** | `redunt-server` binary; config; shard-per-core runtime (pinned shards, bounded cross-shard queues, sync local exec + async boundary); wire protocol (Tonic gRPC or a minimal protocol); admin endpoints (Axum); `make dev/kill/check` working. |
| **Acceptance criteria** | (1) A client can create tables, insert/read/update records, create indexes and projections, and query via the wire protocol. (2) Throughput scales with cores on the concurrency workload (Exp. 6) without lock contention blow-ups. (3) `make dev` starts; `make kill` stops; `make check` green. (4) No async task per storage op. |
| **Confidence** | ◐ |

### WS7 — Distributed partitioning

| Field | Detail |
|-------|--------|
| **Goal** | Virtual partitions (candidate 4096), stable hashing, node-count-independent partition map, ownership epochs/fencing, routing (ADR-007). |
| **Dependencies** | WS6. Uses Exp. 7 findings. |
| **Deliverables** | `redunt-partition`; VP routing; partition map; ownership epochs + fencing tokens; a local partition-migration simulator; colocation of related records. |
| **Acceptance criteria** | (1) Adding/removing a node reassigns **whole VPs** and moves the minimum data (Exp. 7 measures records moved). (2) Routing is **not** `hash % node_count`. (3) Stale owners are fenced by epoch. (4) Related records colocate by shared partition key. |
| **Confidence** | ◐ |

### WS8 — Replication

| Field | Detail |
|-------|--------|
| **Goal** | Per-partition Raft groups (RF=3), leader-based writes, quorum acks, WAL shipping, follower reads, snapshot transfer, failure detection, election, replica recovery (ADR-007; [`replication.md`](./replication.md)). |
| **Dependencies** | WS7. Uses Exp. 8 feasibility findings. |
| **Deliverables** | Raft integration (established library — **OpenRaft** or `etcd-io/raft`; **verify**); per-partition groups; quorum commit; log compaction + snapshot transfer; follower reads with reported staleness. |
| **Acceptance criteria** | (1) A write is durable on a quorum (2/3) and survives one replica loss. (2) Leader failure triggers election; the partition resumes without data loss. (3) A far-behind replica catches up via snapshot then incremental log. (4) No single global consensus group exists. (5) Documented consistency/durability contract. |
| **Confidence** | ○ (library fit + snapshot cost are the key risks). |

### WS9 — Cluster management

| Field | Detail |
|-------|--------|
| **Goal** | The **control plane**: cluster metadata, node membership, partition ownership, replica placement, schema/projection metadata, rebalancing, topology epochs (ADR-007 §3.5). |
| **Dependencies** | WS7, WS8. |
| **Deliverables** | Control-plane service (small, replicated via the same Raft machinery — **not** a global data-plane group); placement/allocator; rebalancing by snapshot + catch-up; metadata catalog. |
| **Acceptance criteria** | (1) Node join/leave updates the partition map and triggers safe migration (snapshot → catch-up → epoch bump → activate → retire). (2) Placement spreads replicas across failure domains. (3) Control plane is separated from the data plane and is **not** on the ordinary write path. |
| **Confidence** | ○ |

### WS10 — Operational tooling

| Field | Detail |
|-------|--------|
| **Goal** | Make the system operable: config, observability, health, recovery/backup tooling, CLI, docs. |
| **Dependencies** | WS6 (extends to WS9). |
| **Deliverables** | Structured config; `tracing` logs; `metrics` + Prometheus export; health/readiness endpoints; recovery/lag inspection commands; backup/restore; a CLI; operator docs. |
| **Acceptance criteria** | (1) All §8 recovery + §12 benchmark metrics are emitted and scrapeable. (2) Health/readiness reflect real state. (3) An operator can inspect projection lag and partition placement. (4) Backup/restore verified by a test. |
| **Confidence** | ● |

---

## 4. Recommended sequencing

Respect dependencies; land each workstream behind a green `make check`.

```
WS1 Storage ──► WS2 Tx ──► WS3 Index ──► WS4 Query ──┐
     │            │              │                    ▼
     └────────────┴──────────────┴──────────►  WS5 Projection
                                                      │
                                                      ▼
                                              WS6 Single-node DB  ◄── (WS10 tooling starts here)
                                                      │
                                                      ▼
                                              WS7 Partitioning
                                                      │
                                                      ▼
                                              WS8 Replication
                                                      │
                                                      ▼
                                              WS9 Cluster mgmt
     (WS10 Operational tooling: starts at WS6, extends through WS9)
```

**Milestones:**

| # | Milestone | Completed workstreams | Definition of done |
|---|-----------|-----------------------|--------------------|
| M1 | Durable substrate | WS1 | Records persist across restart; codec fuzzed. |
| M2 | Transactions | WS1–WS2 | Crash recovery + snapshot isolation on one node. |
| M3 | Indexed reads | WS1–WS3 | Indexed queries beat scans; index writes atomic. |
| M4 | Query surface | WS1–WS4 | Filter/sort/paginate + query-backed fields. |
| M5 | Projections | WS1–WS5 | Exp. 4 scenario passes; incremental, not recompute. |
| M6 | **Single-node ReduntDB** | WS1–WS6 | Runnable process; multicore scaling; wire protocol. |
| M7 | Distributed routing | WS1–WS7 | Virtual partitions + safe migration. |
| M8 | Replication | WS1–WS8 | RF=3 quorum writes; failover; snapshot catch-up. |
| M9 | Cluster | WS1–WS9 | Automated placement + rebalancing. |
| M10 | Operable | WS1–WS10 | Metrics/health/backup/CLI/docs; benchmark report. |

**Facts vs recommendation:** the dependency edges are **facts** (they follow from the
data/control flow in the overview). The *order within independent branches* (e.g. WS3
before WS4) is a **recommendation**; a team could parallelize WS3/WS4 partially.

---

## 5. Confidence and risk register

| Risk | Where | Impact | Mitigation | Confidence |
|------|-------|--------|-----------|-----------|
| **Incremental projection correctness** (fan-out, deletes, backfill-vs-live) | WS5 | High | Exp. 4 must pass; idempotent change application; delta-based maintenance (Materialize model); conservative fallback to rebuild. | ○ |
| **Substrate single-writer** (redb) vs shard-per-core writers | WS2/WS6 | Medium | One `StorageEngine` instance per shard/partition; keep the trait swap boundary open for an LSM. | ◐ |
| **Raft library fit** (async model, snapshots, membership) | WS8 | High | Spike **two** libraries in Exp. 8; pick on fit, not popularity. | ○ |
| **Snapshot transfer cost** (large partitions) | WS8 | Medium | Bound partition size; reuse substrate snapshots; learners for catch-up. | ○ |
| **Write amplification** (versioning + WAL + index + projection) | WS2/WS3/WS5 | Medium | Measure (§12); batch commit; document bounded transaction sizes. | ◐ |
| **UUIDv7 time-sortability hotspot** | WS7 | Medium | Adopt hash-sharded / bucketed keys for monotonic write hotspots (CockroachDB lesson). | ◐ |
| **Shard-per-core scheduling hazard** (long task blocks a core) | WS6 | Medium | Bound per-shard work; offload heavy background work (compaction/backfill/snapshot). | ◐ |
| **Distributed-consistency cost** (quorum writes) | WS8 | Medium | Keep colocated single-partition writes the fast path; measure the quorum tax. | ◐ |
| **Scope creep** (building distributed before local is solid) | All | High | Enforce sequencing: no WS7+ before M6. | ● |

---

## 6. Prototypes → components (stepping stones, not production)

**Explicit:** Phase 0 prototypes are **throwaway validation artifacts**. They prove an
idea; they are **not** the Phase 1 implementation and must not be shipped as-is.

| Phase 0 artifact | Validates | Phase 1 component (rebuilt properly) |
|------------------|-----------|--------------------------------------|
| Exp. 1 record storage | Record codec + substrate fit vs redb | WS1 `redunt-core` + `redunt-storage` |
| Exp. 2 indexing | Hash/ordered/composite index behavior | WS3 `redunt-index` |
| Exp. 3 WAL + tx | Recovery, atomic batches, basic OCC | WS2 WAL/MVCC/OCC |
| Exp. 4 projections | Backfill + incremental maintenance + recovery | WS5 `redunt-projection` |
| Exp. 5 query-backed fields | On-demand large-collection access | WS4 query-backed resolver |
| Exp. 6 concurrency | Shard-per-core scaling, bounded queues | WS6 runtime |
| Exp. 7 partitioning | VP routing, migration, epochs | WS7 `redunt-partition` |
| Exp. 8 replication feasibility | WAL shipping, Raft integration, snapshots | WS8 replication |

**Rule:** a Phase 1 component may **reuse an idea** from a prototype, but must be
**rewritten** with the dev standards of `PLAN.md` §16 (strict typing, structured errors,
no fake implementations, tests) and the full guarantee documentation.

---

## 7. Out of scope for Phase 1

- **Distributed transactions** (2PC / cross-partition atomicity) — deferred (ADR-005).
- **Serializable isolation** — snapshot isolation first; stronger isolation is later.
- **Every index type** — full-text/geospatial/inverted/bitmap/learned are roadmap items
  prioritized by workload (ADR-004).
- **A complete SQL engine** — no JOIN-first planner; relational features are a layer, not
  the foundation.
- **A custom LSM / custom Raft** — forbidden unless measurements justify (ADR-001, §14).
- **Microservices / mandatory network split of compute and storage** — forbidden (ADR-008).
- **Multi-region / geo-distribution** — after single-cluster replication is proven.

---

## References

- Internal: [`reduntdb-overview.md`](./reduntdb-overview.md),
  [`rust-architecture.md`](./rust-architecture.md),
  [`replication.md`](./replication.md),
  [`recovery.md`](./recovery.md),
  [`storage-engine-comparison.md`](../../inspirations/storage-engine-comparison.md),
  [`TASKS.md`](../../../TASKS.md), [`PLAN.md`](../../../PLAN.md) §10, §11, §16, §17.
- Taft, R. et al. *CockroachDB: The Resilient Geo-Distributed SQL Database.* SIGMOD 2020.
  https://dl.acm.org/doi/10.1145/3318464.3386134
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm (Raft).*
  USENIX ATC 2014. https://raft.github.io/
- McSherry, F. et al. *Differential Dataflow.* CIDR 2013.
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- ScyllaDB shard-per-core architecture.
  https://www.scylladb.com/product/technology/shard-per-core-architecture/
- redb. https://github.com/cberner/redb · OpenRaft. https://github.com/databendlabs/openraft
