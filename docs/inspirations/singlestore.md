# SingleStore (formerly MemSQL) — Research Deep-Dive

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8
> (SingleStore). This document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> SingleStore is the reference for **HTAP in one engine**: it keeps a fast in-memory
> **rowstore** (lock-free skip-list indexed) and an on-disk **columnstore** in the same
> database, distributes both by **hash partitioning** across **leaf** nodes behind query-
> routing **aggregator** nodes, and **generates native machine code** for each query shape.
> It is directly relevant to ADR-005 (MVCC), ADR-006 (row+column projections), ADR-007
> (hash partitioning) and ADR-008 (execution efficiency).

---

## 1. What problem it solves

SingleStore targets **mixed operational and analytical workloads on one system** ("HTAP"):
high-concurrency transactional reads/writes *and* large analytical scans/queries over the
same tables, without stitching together a separate OLTP database and a separate warehouse
(and without ETL copying data between them). It aims to give:

- **OLTP latency** for point reads/writes and small transactions.
- **OLAP scan throughput** for aggregations over large tables.
- **Horizontal scale** by adding leaf nodes.
- **Familiar SQL** (MySQL wire protocol) with distributed-SQL extensions.

The value for ReduntDB is not the relational surface but the **storage stratification**
(row-optimized + column-optimized for the same logical data), the **hash-partition
distribution**, and the **compiled execution** model.

---

## 2. Fundamental data model

- **Relational tables** (MySQL-compatible), with extensions for distributed SQL, JSON,
  geospatial, and vector data. A sharded table declares a **`SHARD KEY`**; a **reference
  table** is small and replicated to every node.
- **Two physical representations of the same logical table:**
  - **Rowstore** — a row-oriented, primarily **in-memory** representation optimized for
    point access and fast concurrent writes.
  - **Columnstore** — a columnar, **on-disk** representation optimized for scans and
    aggregation.
  A table's storage type is chosen explicitly (`ROWSTORE` vs `COLUMNSTORE`); **Universal
  Storage** narrows the gap by giving the columnstore transactional characteristics so a
  single table type can serve both OLTP and OLAP.
- **Segments.** Data is stored in **segments** (million-row-scale chunks). A rowstore segment
  lives in memory; a columnstore row segment lives on disk (or object storage) and is made
  of **column segments** (one per column).
- **Column groups (optional).** A **column group index** stores a materialized copy of
  selected columns of a row as a separate structure, giving fast full-row retrieval and
  updates directly on the columnstore — "both fast lookups and fast analytics on the same
  table" without moving data between rowstore and columnstore.

---

## 3. Physical storage architecture

**Rowstore (in-memory).**

- Rows are held **in memory** in lock-free ordered structures keyed by the primary key; the
  index is a **lock-free skip list** (probabilistic, ordered, cheap to implement lock-free,
  and memory-friendly relative to a B-tree).
- Durability is provided out-of-band: each partition keeps a **transaction log** of DDL/DML,
  and periodic **snapshots** capture committed in-memory data. Recovery loads the latest
  snapshot and replays the transaction log from the snapshot's start point — i.e. a
  **checkpoint + redo log** model rather than a per-write page-flush WAL.

**Columnstore (on-disk).**

- A columnstore index is organized into **row segments** grouped by a **sort key**; each row
  segment contains a **column segment per column**, compressed and stored on disk (or object
  storage).
- **In-memory segment for new rows.** Each columnstore partition keeps an **in-memory
  rowstore-backed segment** that buffers recent inserts/updates; a **flush** moves it to disk.
- **Background merger.** A background algorithm reorganizes rows so that the number of
  **sorted row segment groups** (ranges of row segments with non-overlapping sort-key ranges)
  stays small, keeping the columnstore "as close to sorted as possible" under continuous
  writes.
- **Metadata in memory.** Per-segment metadata — row counts, **min/max values per column**
  (used to prune segments), and a **deleted-row bitmask** — is kept in in-memory rowstore
  metadata structures for fast filter-driven file elimination.
- **Deletes are tombstones.** Columnstore deletes are marked in the segment bitmask and
  physically reclaimed later by background merge/GC.

---

## 4. Indexing architecture

- **Primary key index.**
  - Rowstore: **lock-free skip list** ordered by primary key (fast point lookup, ordered
    range scan, concurrent lock-free updates).
  - Columnstore: **sort key** ordering plus per-segment **min/max metadata** for segment
    pruning; an effective sort key lets highly selective queries read few segments.
- **Secondary indexes.** B-tree-based secondary indexes are supported on rowstore tables;
  columnstore tables rely more on sort key + segment pruning + optional column groups than on
  many secondary B-trees.
- **Column group indexes** act as a narrow covering structure for full-row access/updates on
  the columnstore.
- **Hash-based distribution interacts with indexing:** because rows are partitioned by
  `SHARD KEY`, primary-key lookups are routed to the owning partition, so a point read is a
  single-partition access when the primary key contains the shard key.
- There is a real **cost-based planner**, but the physical design (shard key, sort key,
  column group) is still largely chosen by the schema author.

---

## 5. Transaction guarantees

- **ACID transactions** with **MVCC**, including **multi-statement** and (with limits)
  **distributed** transactions spanning partitions/leaves.
- **Default isolation is snapshot-based via MVCC**, so readers and writers do not block each
  other. **`SELECT ... FOR UPDATE`** forces reading the latest version with a write lock held
  until commit, giving **serializable** behavior for cases that need it (e.g. financial
  updates) — it deliberately bypasses MVCC's snapshot reads.
- **Durability** is per the checkpoint+redo model described above (snapshot + transaction
  log per partition).
- **HA transactions.** In high-availability mode a partition has a **primary and a replica**
  on separate leaves; transactions are sent to the primary, which streams its log to the
  replica. Failover promotes the replica.
- This is a **strong-consistency, transactional** model — much closer to what ADR-005 wants
  for source records than the AP systems elsewhere in this research set.

---

## 6. Concurrency model

- **MVCC + lock-free data structures.** Reads see a consistent snapshot without blocking
  writers; writes create new versions in lock-free skiplist structures.
- **Skip-list indexing** is chosen partly because it is easy to make **lock-free**, so
  concurrent inserts/updates do not serialize on a global lock.
- **Per-partition execution.** Work is distributed across partitions and leaves; a
  single-partition query is a local operation, while a distributed query fans out and
  merges.
- **Two-tier roles.** Aggregators route/plan/merge; leaves store and execute. Each is
  multi-threaded and horizontally scalable, and there is **no single point of failure** in
  the design (both tiers are resilient).
- Contrast with ADR-008: SingleStore parallelizes within nodes and across a network, whereas
  ReduntDB's Phase 1 target is a **shard-per-core, shared-nothing modular monolith** —
  ReduntDB should borrow the lock-free/versioned concurrency ideas, not the mandatory
  two-tier network split.

---

## 7. Distribution and replication model

```
                 clients
                    |
        +-----------+-----------+
        |  aggregator nodes     |   route queries, merge results
        +-----------+-----------+
                    |
        +-----------+-----------+
        |    leaf nodes         |   store partitions, execute locally
        |  [partition p + repl] |   hash(SHARD KEY) -> partition
        +-----------------------+
```

- **Hash-based partitioning.** Every sharded table declares a `SHARD KEY`; the shard key's
  value is **hashed** to select a **partition**, and partitions are distributed evenly across
  leaf nodes. Hash partitioning spreads rows uniformly (versus range partitioning).
- **Reference tables** are replicated in full to every leaf (joins against small dimension
  tables stay local).
- **Aggregator tier** routes queries to leaves, aggregates partial results, and returns them;
  multiple aggregators allow client-side load balancing. The tier is stateless with respect
  to data (leaves are storage+compute).
- **HA / redundancy.** With redundancy level 2, each partition has a primary and replica on
  different leaves; the primary ships transaction logs to the replica, enabling automatic
  failover.
- **Explicit rebalancing.** `REBALANCE PARTITIONS` (and related commands) move data; the
  system **never moves data implicitly** — scaling and recovery are explicit operations.
- Compare with ADR-007: SingleStore validates **hash partitioning into many partitions**,
  but couples partitions to a fixed number derived at `CREATE DATABASE` time and requires an
  explicit rebalance; ReduntDB instead fixes a **virtual-partition count** independent of
  node count with a partition map and ownership epochs.

---

## 8. Consistency model

- **Strong consistency within the transactional model.** MVCC snapshot isolation by default,
  with `SELECT ... FOR UPDATE` for serializable cases; HA replicas are kept in sync via log
  shipping from the primary, so failover preserves committed data.
- **Single-partition operations are local and strongly consistent**; **distributed
  transactions** provide atomicity across partitions at the cost of coordination.
- **No "eventual" semantics as the default** for user data (unlike ClickHouse's replicated
  parts or Cassandra's tunable levels) — the model is transactional-first.
- Because distribution is **hash-based**, there is no notion of "stale replica reads" by
  default; reads go to the owning (primary) partition.
- Lesson for ReduntDB: STRONG consistency for source records (ADR-005) with an explicit,
  documented isolation level is the right posture; configurability belongs at the
  **derived-projection** layer (ADR-006), not as a per-read knob on authoritative data.

---

## 9. Known performance bottlenecks

- **Rowstore is memory-bound.** The in-memory rowstore's working set must largely fit in RAM;
  larger-than-memory rowstore tables degrade. This is exactly the "RAM thesis" the product
  outgrew, driving the columnstore and Universal Storage.
- **Cross-node transaction cost.** Distributed transactions spanning partitions/leaves add
  coordination round trips and lock/latency cost versus single-partition commits.
- **Aggregator as a funnel.** Aggregators route and merge results; under many small queries
  or large distributed joins they can become a throughput/capacity concentration point
  (hence the guidance to add more aggregators for more concurrency).
- **Columnstore not designed for frequent small updates.** Update-heavy workloads on
  columnstore tables stress the in-memory buffering segment and the background merge;
  point-update performance is the weak side of the columnar layout.
- **Merge / sort maintenance.** Keeping the columnstore near-sorted is background work that
  competes for resources; a poorly chosen sort key leaves many overlapping row segments and
  hurts query pruning.
- **Code-generation cost.** Compiling many distinct query **shapes** costs CPU and memory;
  plans are cached per shape, so a high-cardinality of distinct query shapes (or plan-cache
  churn) is a known pressure point, and COMPILE-related warnings/latency occur before a plan
  is cached.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **Dual (row + column) physical representation of the same logical data (ADR-006).**
  SingleStore's rowstore/columnstore split is the clearest industry precedent for ReduntDB's
  projections: a row-oriented source record store plus column-oriented **physical
  projections** for analytics, with the source remaining authoritative.
- **Column groups (narrow covering structures) for full-row access on columnar storage
  (ADR-004/006).** Storing a materialized copy of selected columns gives both fast lookups
  and fast scans on one structure — a pattern ReduntDB can mirror in projection design.
- **MVCC with non-blocking reads and an explicit stronger mode (ADR-005).** Snapshot
  isolation by default plus a lock-based escape hatch for serializable cases is a sensible,
  documented isolation contract.
- **Lock-free ordered in-memory index (skip list) (ADR-004/ADR-008).** A lock-free skiplist
  is a strong candidate for an in-memory ordered index where update contention is high;
  ReduntDB should evaluate it alongside a B-tree.
- **Hash partitioning into many partitions (ADR-007).** Hashing a shard key into a fixed set
  of partitions gives uniform distribution; ReduntDB adopts the hash-to-partition idea but
  decouples partition count from node count (virtual partitions).
- **Code generation / JIT for query execution (ADR-008).** Compiling a normalized query plan
  to native code (SingleStore uses an LLVM-based compiler and an MPL intermediate form)
  removes interpreter overhead for hot expressions; ReduntDB should compile expression/
  projection evaluation, with a **plan cache keyed by query shape**.
- **Reference-style replicated small tables.** Colocating/replicating small hot dimensions
  removes a network hop from joins — relevant to ReduntDB's colocation goal (§3.5).
- **Checkpoint + redo-log durability.** Snapshot-plus-transaction-log recovery is a clean,
  well-understood durability model worth considering alongside a per-write WAL (ADR-001/005).

## 11. Concepts ReduntDB should AVOID (and why)

- **A mandatory two-tier aggregator/leaf network split (ADR-008).** ReduntDB Phase 1 is a
  modular monolith; it must not require a network hop between query and storage, and must not
  introduce an aggregator funnel as a structural bottleneck.
- **A memory-bound rowstore as the primary system of record.** ReduntDB's durable substrate
  must not assume the working set fits in RAM (ADR-001); in-memory structures should be
  caches over a durable store, not the store itself.
- **Node-count-derived partition count with explicit rebalancing only (ADR-007).** ReduntDB
  fixes the virtual-partition count independent of nodes and rebalances automatically by
  moving whole VPs, rather than deriving partitions at database-creation time.
- **Distributed (cross-partition) transactions as the default path (ADR-005).** Colocated,
  single-partition transactions are ReduntDB's fast path; distributed transactions are
  deferred, not the normal case.
- **Recompiling per query shape without effective caching.** Compilation CPU/memory must be
  bounded by a shape-keyed plan cache; otherwise codegen latency and memory become a
  bottleneck.
- **Columnar storage as the target of frequent in-place updates.** ReduntDB must not route
  its transactional update/delete path through a columnar, merge-maintained structure;
  columnar layouts belong on derived projections, not on the authoritative record path.
- **Application-chosen physical design (shard key/sort key) as the only lever.** ReduntDB's
  ADR-004 aims for plannable indexes and ADR-006 for declaratively maintained projections,
  reducing the burden of hand-tuning physical layout.

---

## Feature-by-feature analysis

| SingleStore mechanism | Verdict | One-line justification |
|-----------------------|---------|------------------------|
| In-memory rowstore (lock-free skip list) | **Adapt** | A great ordered in-memory index and concurrency model, but the store must not *require* everything in RAM (ADR-001). |
| On-disk columnstore (segments, sort key, min/max pruning) | **Adopt (for projections)** | Ideal read layout for analytical projections of flat records (ADR-006). |
| Universal Storage (row + column for one table) | **Adopt (as projection model)** | Direct precedent for ReduntDB's authoritative source store plus columnar projections. |
| Column group index (narrow covering structure) | **Adopt** | Gives fast lookups and fast scans on one structure; useful in projection design (ADR-004/006). |
| Hash partitioning by `SHARD KEY` | **Adopt (adapted)** | Uniform distribution idea adopted, but partition count decoupled from node count (ADR-007). |
| Aggregator/leaf two-tier topology | **Avoid (Phase 1)** | Mandatory query↔storage network hop contradicts the modular-monolith model (ADR-008). |
| Reference tables replicated to all leaves | **Adapt** | Replicate/colocate small hot dimensions to avoid join hops (§3.5). |
| Code generation / JIT (LLVM, MPL) | **Adopt** | Compiles hot expression evaluation; pair with a snapshot-based plan cache (ADR-008). |
| MVCC with non-blocking reads | **Adopt** | Matches the snapshot-isolation goal (ADR-005). |
| `SELECT FOR UPDATE` serializable escape hatch | **Adapt** | An explicit, opt-in stronger isolation mode is a good contract pattern (ADR-005). |
| Primary + replica partition with log shipping | **Adapt** | Leader-based replication matches ADR-007's per-partition Raft direction (leadership) rather than leaderless. |
| Explicit `REBALANCE PARTITIONS` (no implicit movement) | **Avoid** | ReduntDB aims for automatic, minimal-data rebalancing via virtual-partition reassignment (ADR-007). |
| Checkpoint snapshot + transaction log durability | **Adapt** | A viable durability model to weigh against a per-write WAL (ADR-001/005). |
| Memory-bound primary store | **Avoid** | Durability must not assume data fits in memory (ADR-001). |
| Cost-based planner over operator trees | **Adopt** | ReduntDB wants plannable index access and projection selection (ADR-004/006). |

---

## Implications for ReduntDB

- **ADR-005 (Transactions):** SingleStore confirms that a modern distributed SQL engine can
  keep **MVCC snapshot isolation** as the default with an **opt-in serializable
  (`SELECT FOR UPDATE`)** mode. ReduntDB adopts this contract for source records and keeps
  distributed transactions deferred.
- **ADR-006 (Projections):** the rowstore/columnstore + Universal Storage design is the
  strongest precedent that **two physical representations of one logical dataset** can
  coexist. ReduntDB's first-class physical projections map directly onto the columnar
  representation, with the source record store as the authoritative row-oriented side.
- **ADR-007 (Partitioning):** SingleStore validates **hash partitioning into many
  partitions**, but couples the count to cluster setup and requires explicit rebalancing.
  ReduntDB corrects this with a **fixed virtual-partition count** independent of node count,
  an automatic partition map, and ownership epochs/fencing tokens.
- **ADR-008 (Concurrency):** SingleStore's **code generation** and **lock-free skip-list
  indexing** are concrete efficiency techniques worth adopting inside a shard, while its
  **aggregator/leaf network split** runs counter to ReduntDB's modular-monolith,
  shard-per-core target.
- **ADR-001 / ADR-003 (Storage):** the checkpoint-snapshot + transaction-log durability
  model and the columnar segment layout are useful inputs to the storage-engine comparison,
  with the explicit caveat that ReduntDB must not assume a memory-resident primary store.
- **ADR-004 (Indexing):** the lock-free skip list and column-group covering structures are
  candidate index/structure designs to evaluate alongside ReduntDB's hash and ordered
  (B-tree) indexes.

---

## References

- SingleStore documentation (home). https://docs.singlestore.com/
- SingleStore — Distributed Architecture / Cluster Components (aggregators, leaves,
  partitions, sharding, reference tables).
  https://docs.singlestore.com/db/v9.1/introduction/distributed-architecture/cluster-components/
- SingleStore — Clustering & sharding (hash partitioning, `SHARD KEY`, redundancy).
  https://docs.singlestore.com/db/v10/introduction/faqs/clustering/
- SingleStore — How the Columnstore Works (row segments, column segments, column groups,
  sort key). https://docs.singlestore.com/db/v9.0/create-a-database/columnstore/how-the-columnstore-works/
- SingleStore — Managing Columnstore Segments (background merger, sorted row segment groups,
  deletes). https://docs.singlestore.com/db/v9.0/create-a-database/columnstore/managing-columnstore-segments/
- SingleStore — Code Generation (MPL, LLVM, plan cache, interpreted-until-compiled).
  https://docs.singlestore.com/db/v8.5/query-data/advanced-query-topics/code-generation/
- SingleStore — Query Compilation (codegen pipeline, plan cache).
  https://docs.singlestore.com/db/v8.1/introduction/faqs/query-compilation/
- SingleStore — Transaction Logs and Snapshots (per-partition logs, in-memory snapshots).
  https://docs.singlestore.com/db/v9.0/user-and-cluster-administration/high-availability-and-disaster-recovery/transaction-logs-snapshots/
- SingleStore blog — *The Story Behind SingleStore's Skiplist Indexes* (lock-free skip list,
  rowstore/columnstore metadata). https://www.singlestore.com/blog/what-is-skiplist-why-skiplist-index-for-memsql/
- SingleStore blog — *Build Resilient Transactional Apps* (MVCC, `SELECT FOR UPDATE`,
  serializable isolation). https://www.singlestore.com/blog/build-resilient-transactional-apps-with-singlestoredb/
- SingleStore blog — *MemSQL is Now SingleStore* (lock-free structures, code generation,
  MVCC, k-safety). https://www.singlestore.com/blog/revolution/
- Pugh, W. *Skip Lists: A Probabilistic Alternative to Balanced Trees.* CACM 1990.
  https://dl.acm.org/doi/10.1145/78973.78977
- Database of Databases — SingleStore (storage engines, snapshots, recovery).
  https://dbdb.io/db/singlestore
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
