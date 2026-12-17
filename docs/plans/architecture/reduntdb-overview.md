# ReduntDB — Architecture Overview (Canonical)

> Status: Phase 0 — documentation. This document is the **single source of truth** for
> Phase 0 architectural decisions. Every other document under `docs/` must remain
> consistent with the decisions recorded here. Where a document disagrees, this
> document wins and the disagreement must be raised as a change request.

## 1. Positioning

ReduntDB is an experimental, Rust-based database built around a **flat-first** data
model rather than a relational-first one. The core design principle:

> Do not force applications to organize their data around traditional relational
> modeling. Organize storage and queries around how applications actually access data.

ReduntDB does **not** depend on foreign keys, enforced referential integrity, mandatory
normalization, or JOIN-heavy query plans as the foundation of the system. It still
provides transactions, durability, and predictable query behavior, and it still allows
SQL-like filtering, sorting, aggregation, and transactional operations. The distinction
is that relational normalization and referential constraints are **not** the foundation.

### 1.1 Fundamental design principles

1. Flat-first storage instead of relational-first storage.
2. No mandatory foreign keys.
3. No mandatory JOIN operations.
4. No requirement to normalize data.
5. No globally sequential integer primary keys.
6. Independent records with globally unique identifiers.
7. Physical projections as first-class database objects.
8. Incremental synchronization instead of unnecessary full recomputation.
9. Strong transactional guarantees where explicitly supported.
10. Configurable consistency for derived data.
11. Sophisticated indexes independent of physical record storage.
12. Horizontal scalability from the architectural foundation.
13. Efficient use of modern multicore hardware.
14. Rust for memory safety, predictable performance, and low-level control.
15. Avoid unnecessary abstraction, allocations, copying, and synchronization overhead.

### 1.2 What ReduntDB is optimizing for

- Fast writes.
- Fast indexed reads.
- Efficient denormalized reads.
- Incrementally maintained physical projections.
- Predictable transactional guarantees.
- Configurable consistency.
- Horizontal scalability.
- Efficient multicore execution.
- Low operational complexity.

ReduntDB is **not** trying to be faster than every existing database. Phase 0 exists to
determine whether this specific combination is technically sound, measurable, and worth
building.

## 2. The three defining ideas

1. **Flat records + independent indexes.** Records are self-contained, globally
   identified values. Indexes are separate storage structures maintained at commit
   time, never embedded in the record.
2. **First-class physical projections.** Projections are persistent, independently
   indexed, automatically maintained read models that copy/derive/aggregate fields from
   source records. Source records remain authoritative.
3. **Configurable consistency.** Source writes are transactional. Derived projections
   may be updated atomically, asynchronously, or deferred — always with an explicit,
   inspectable consistency contract, never a silent staleness.

Everything else (MVCC, WAL, partitioning, replication, shard-per-core execution) is in
service of these three ideas.

## 3. Canonical decisions (ADR index)

The following decisions are canonical for Phase 0. Each has a full ADR under
`docs/plans/decisions/`. Confidence and finality are stated per ADR.

| ADR | Decision | Recommendation | Status |
|-----|----------|----------------|--------|
| ADR-001 | Storage engine | Pluggable `StorageEngine` trait; Phase 1 durable single-node substrate = **redb** (pure-Rust, ACID, B-tree KV), with RocksDB and a custom LSM as evaluated alternatives | Provisional |
| ADR-002 | Record identifiers | **UUIDv7** (128-bit, time-sortable, no central allocator) | Final (Phase 1) |
| ADR-003 | Record format | Compact binary: header + sorted typed field array, varint/zigzag, CRC32; JSON is a *bounded field type*, never the mandatory encoding | Provisional |
| ADR-004 | Indexing | Modular `Index` trait; `HashIndex` (equality) + `OrderedIndex` (B-tree range + composite prefix scans) over a canonical order-preserving `IndexKey` | Provisional |
| ADR-005 | Transaction model | MVCC snapshot version chains + WAL + optimistic concurrency control → snapshot isolation; single-node first; distributed transactions deferred | Provisional |
| ADR-006 | Projection engine | Declarative projections with column lineage, change-event-driven incremental maintenance, sync modes ATOMIC/ASYNC/DEFERRED, lag tracking | Provisional |
| ADR-007 | Partitioning | Virtual partitions (candidate 4096) + stable hashing + node-count-independent partition map + ownership epochs/fencing tokens | Provisional |
| ADR-008 | Concurrency model | Shard-per-core, shared-nothing; synchronous local execution; async only for network/IO/coordination; bounded cross-shard queues | Provisional |
| ADR-009 | Version-key encoding | MVCC `commit_ts` key component = fixed-width **inverted big-endian u64** (LEB128 is not lexicographically order-preserving, so `desc(varint(commit_ts))` returned the wrong latest version) | Provisional |

### 3.1 Storage (ADR-001, ADR-003)

- A `StorageEngine` / `Store` trait abstracts the durable key-value substrate. The
  logical record model is **independent** of the physical substrate.
- Phase 1 recommendation: **redb** as the durable single-node substrate. Rationale:
  pure Rust (no C++ toolchain, easy cross-compilation), real ACID transactions, MVCC —
  compatible with our snapshot-isolation goal, simple operations. Trade-off: B-tree
  write path is less write-optimized than an LSM.
- Evaluated but not chosen for Phase 1: **RocksDB** (LSM, best write throughput, high
  operational/write-amplification cost, C++ build dependency), a **custom LSM** (retains
  full control, high engineering cost — deferred), **Fjall**, **sled**.
- Record encoding is compact binary (see ADR-003 / `record-format.md`). JSON is stored
  as one bounded field type (`JSON(n)`), not as the physical representation of every
  record.

### 3.2 Transactions (ADR-005)

- MVCC snapshot version chains tagged by `CommitTs`; tombstones mark deletes.
- Write-ahead log with length-prefixed, CRC-protected frames and torn-tail recovery.
- Optimistic concurrency control: reads validate at commit against the snapshot; write
  conflicts abort and retry.
- Target isolation: **snapshot isolation** on a single node first. Serializable and
  distributed transactions are explicitly **deferred**.
- Guarantee documentation rule (from PLAN.md §11 Exp.3): never claim ACID from a simple
  successful write test. Each prototype must state exactly which guarantees it provides
  and which it does not.

### 3.3 Projections (ADR-006)

Projection field categories:

- **Materialized source fields** — `col T REFERENCES src.col` (copied value).
- **Computed fields** — `col T COMPUTED AGG(...)` (incrementally maintained aggregates).
- **Bounded JSON fields** — `col JSON(n)` with a byte ceiling and bounded arrays.
- **Query-backed fields** — `col QUERY MIMIC FROM child WHERE child.parent = this.id`,
  storing a **compiled query definition**, not embedded records. Resolved on demand with
  filters, sort, keyset pagination, limits, timeouts, snapshot awareness.

Maintenance pipeline:

```
Source record update -> transactional WAL / commit log -> change event
  -> dependency registry -> affected projection resolver
  -> incremental projection planner -> projection update -> projection indexes updated
```

Sync modes (conceptual names):

- `SYNC ATOMIC` — source and projection update share a transaction boundary.
- `SYNC ASYNC` — source commits; a durable background worker updates projections; lag allowed.
- `SYNC DEFERRED` — updates accumulated and processed on a schedule/batch/explicit maintenance.

Every mode has a documented guarantee. The database must **never** report a projection
as current when it is stale. Lag metadata (last applied source commit, projection
version, pending changes, lag, failed update count) is exposed.

### 3.4 Indexing (ADR-004)

- Indexes are independent storage structures. A record does not contain its index
  representation.
- Phase 0 index types: primary ID lookup, hash (equality), ordered (B-tree: range +
  composite prefix scans), composite/covering as extensions of ordered.
- A canonical, order-preserving `IndexKey` encoding is the shared contract across index
  implementations (so hash equality and ordered comparison agree).
- Phase 0 deliberately does **not** implement every index type (full-text, geospatial,
  inverted, bitmap, learned indexes) — they are roadmap items, prioritized by workload.

### 3.5 Distribution (ADR-007)

- **Identity ≠ routing ≠ location.** Record ID (UUIDv7) is global and permanent;
  partition key maps to a logical virtual partition; the partition map maps VPs to
  physical nodes; physical location is disk/shard/replica. Moving a record never changes
  its ID.
- Virtual partitions: a fixed count (candidate 4096) independent of node count. Routing
  uses stable/bounded hashing, **not** `hash(key) % node_count`.
- Adding/removing a node reassigns whole VPs, moving the minimum necessary data.
- Ownership epochs + fencing tokens guard against split-brain during migration.
- Replication is planned as **per-partition Raft groups** (RF=3). No single global
  consensus group. Control plane (cluster metadata, placement, rebalancing) is separated
  from the data plane (reads, writes, WAL, MVCC, indexes, replication traffic).
- Related records (e.g. `orders`, `order_items`, `order_flat`) are colocated by a shared
  logical partition key where practical; hot/large tenants can be split across partitions
  via bucketing.

### 3.6 Execution (ADR-008)

- **Shard-per-core**, shared-nothing: one shard per core owning its partitions, cache,
  and indexes. Aimed at the ScyllaDB model.
- Synchronous local execution for storage operations; asynchronous (Tokio) only for
  network, I/O, and cross-shard coordination. No async task per tiny storage op.
- Bounded queues between shards; batch processing; NUMA-aware placement.
- Modular monolith, not microservices.

## 4. Scope boundaries (Phase 0)

Phase 0 **must not**: build a production database; implement every index type; build a
complete SQL engine; implement distributed transactions before the local model is
validated; write a custom Raft; write a custom LSM without comparing existing engines;
introduce microservices; use JSON as the mandatory physical encoding; embed huge child
collections in projections; recompute entire projections per source update; introduce
mandatory foreign keys; require normalization; assume every projection update must be
synchronous; sacrifice correctness for benchmark numbers; **invent benchmark results**;
or treat theoretical performance as measured performance.

## 5. Document map

- `docs/inspirations/*` — deep-dives into reference systems and a storage-engine comparison.
- `docs/plans/architecture/*` — the ReduntDB specification (this file is the overview).
- `docs/plans/decisions/ADR-*.md` — one record per major decision, with alternatives, trade-offs,
  confidence, evidence, and finality.
- `docs/plans/experiments/*` — design and results for the eight Phase 0 experiments.
- `docs/plans/benchmarks/*` — methodology, environment, results, conclusions.
- `TASKS.md` — outstanding work inventory.
- `.checkpoint.md` — interruption/recovery state; authoritative for "where were we".

## 6. References

This overview synthesizes the detailed research under `docs/inspirations/`. Primary
references are listed there. Key cross-cutting sources:

- Raft consensus — Ongaro & Ousterhout, *In Search of an Understandable Consensus
  Algorithm* (USENIX ATC 2014). https://raft.github.io/
- Dynamo/consistent hashing — DeCandia et al., *Dynamo: Amazon's Highly Available
  Key-value Store* (SOSP 2007). https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- MVCC / snapshot isolation — Berenson et al., *A Critique of ANSI SQL Isolation Levels*
  (SIGMOD 1995). https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Differential dataflow / incremental view maintenance — McSherry et al.,
  *Differential Dataflow* (CIDR 2013). https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- LSM-tree — O'Neil et al., *The Log-Structured Merge-Tree (LSM-Tree)* (1996).
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
