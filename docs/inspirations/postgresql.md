# PostgreSQL — Architecture Deep Dive

> Scope: Phase 0 research for ReduntDB. This document focuses on PostgreSQL's internal
> separation of **storage, indexes, transactions, and execution**, and identifies which
> mechanisms can be adapted without adopting relational constraints as ReduntDB's
> foundation. It must remain consistent with `docs/plans/architecture/reduntdb-overview.md`
> (ADR-001..008).

## 1. What problem it solves

PostgreSQL is a general-purpose, standards-compliant **relational** database with strong
ACID guarantees, extensibility (types, operators, index access methods), and a mature
cost-based planner. It solves the problem of running correct, concurrent, crash-safe
tabular workloads with rich query capabilities and extensibility, on a single primary with
optional streaming replicas.

For ReduntDB the value is not PostgreSQL's relational foundation (tables, foreign keys,
JOIN-heavy plans) but its **clean internal decomposition**: the storage layer (heap), the
index layer (access methods), the transaction layer (MVCC + WAL), and the execution layer
(planner + executor) are largely independent. ReduntDB wants that decomposition without
the relational assumptions.

## 2. Fundamental data model

- **Tables of tuples.** A relation is a heap of **tuples (rows)** with a fixed schema; the
  physical row does not imply an order. Rows are addressed by a **TID / ctid**
  `(block_number, item_pointer)`, which is the physical location an index stores.
- **Systems catalogs** describe schema; types are extensible.
- **TOAST (The Oversized-Attribute Storage Technique).** Values too large to fit inline are
  compressed and/or moved to a side TOAST table, keeping the main tuple compact. This is a
  direct precedent for ReduntDB's "large-value overflow storage" (§9.1 of PLAN.md).
- **JSONB** stores JSON as a **decomposed binary** value (parsed, key-deduplicated, binary-
  ordered), queryable with operators and indexable via GIN. It is a *field type* here, not
  the representation of every record — exactly the bounded-JSON stance of ADR-003.

## 3. Physical storage architecture

- **Heap files.** A relation is a set of **8 KB pages**. Page layout: a header, an array of
  **line pointers (item pointers)** growing up from the front, and tuples growing down from
  the back. Each tuple is addressed by its line-pointer index.
- **Segment files.** Large relations are split into 1 GB segment files.
- **Free Space Map (FSM)** tracks free space per page for inserts; the **Visibility Map
  (VM)** marks all-visible (and all-frozen) pages, enabling **index-only scans** and cheaper
  vacuum.
- **Buffer management.** A shared buffer pool (`shared_buffers`) holds pages. Pages are
  located via a buffer hash table; access takes a **pin** (refcount) plus a per-buffer
  content lock/latch. Eviction uses a **clock-sweep** policy. Pinning is what makes index-
  only scans and HOT updates safe.
- **WAL (write-ahead logging).** All changes are written to the WAL before the heap page is
  flushed. WAL is a stream of **records/log-sequence-numbered (LSN)** redo entries split
  into 16 MB segments. `full_page_writes` guards against torn pages; `synchronous_commit`
  controls durability vs latency. Recovery replays the WAL from the last checkpoint.
- **Checkpointing.** The checkpointer periodically flushes dirty buffers and records a
  **redo point**; crash recovery then only replays WAL after the checkpoint. Checkpoints
  bound recovery time at the cost of I/O bursts; the background writer smooths page flushing.
- **Vacuum and GC.** Because MVCC keeps old row versions in the heap, PostgreSQL needs
  **VACUUM** to reclaim dead tuples. **Autovacuum** runs it automatically. VACUUM also
  performs **freezing** to prevent transaction-ID (XID) **wraparound**. HOT (Heap-Only
  Tuple) updates avoid new index entries when indexes are unchanged. Long-running
  transactions hold back the "xmin horizon" and cause bloat.

## 4. Indexing architecture

Indexes are separate physical structures that store TIDs; a tuple does not embed its index
entries. This is precisely ReduntDB ADR-004's model. Index **access methods** are pluggable:

- **B-tree** — the default; balanced, supports equality and range, ordered scans, and
  multicolumn indexes with left-prefix rules. Lehman–Yao style concurrent B-tree algorithms
  underlie the locking design; PostgreSQL added B-tree **deduplication** of duplicate keys.
- **Hash** — equality only; WAL-logged and crash-safe in modern versions.
- **GIN (Generalized Inverted Index)** — inverted index mapping element → posting list;
  used for arrays, JSONB, and full-text search.
- **GiST (Generalized Search Tree)** — a balanced, extensible tree for geometric, range,
  and nearest-neighbor data; the basis for many extensions (e.g. PostGIS).
- **SP-GiST** — space-partitioned GiST for point/quadtree/radix data.
- **BRIN (Block Range Index)** — stores min/max summaries per block range; tiny and cheap,
  effective only when data is physically correlated with the indexed column (e.g.
  append-only timestamps).
- **Partial indexes** index only rows matching a predicate; **expression (functional)
  indexes** index computed expressions; **covering indexes** allow index-only scans
  (enabled by the visibility map).

## 5. Transaction guarantees

- **MVCC via xmin/xmax.** Each tuple header carries `xmin` (creating transaction), `xmax`
  (deleting/locking transaction), `cid`, command id, and an **infomask**. An `INSERT` stamps
  `xmin`; a `DELETE` sets `xmax`; an `UPDATE` writes a **new tuple version** and sets the old
  tuple's `xmax` (no in-place update). Visibility is decided per snapshot, so readers never
  block writers.
- **Isolation levels.** Read Committed (default), Repeatable Read (snapshot), and
  Serializable. PostgreSQL's Serializable is implemented via **SSI (Serializable Snapshot
  Isolation)** — snapshot isolation plus predicate/`SIRead` locking and dangerous-structure
  detection to prevent write skew (Ports & Grittner, VLDB 2012).
- **Lock management.** MVCC removes read/write data-lock conflicts, but PostgreSQL still has
  a heavyweight **lock manager** for table locks, row locks (via `xmax` + infomask on write
  conflicts), advisory locks, and predicate locks for SSI. Deadlocks are detected by a
  lock-wait graph search. This is the pattern ReduntDB's optimistic conflict-abort/retry
  (ADR-005) improves on by avoiding an in-place row-lock layer.

## 6. Concurrency model

- **Multi-process**, shared-memory architecture: a postmaster forks one **backend process
  per connection**, all sharing the buffer pool and lock manager. Parallelism within a query
  is achieved by additional worker processes, not threads.
- Concurrency control is **MVCC (readers don't block writers) + heavyweight locks (writers)**.
- **Parallel execution**: the planner can add `Gather`/`Gather Merge` nodes and run parallel
  sequential scans, parallel index scans, parallel hash/nested-loop joins, and parallel
  aggregation using a pool of worker processes.
- This process-per-connection model is operationally heavy relative to ReduntDB's target
  **shard-per-core, shared-nothing, threads** design (ADR-008), which avoids both the
  per-connection process cost and the shared-cache synchronization.

## 7. Distribution and replication model

- **Physical (streaming) replication.** Standby servers replay the primary's WAL byte-for-
  byte; requires the same major version and platform layout. Supports synchronous and
  asynchronous modes; replicas are read-only hot standbys.
- **Logical replication.** **Logical decoding** interprets WAL records into logical changes
  (INSERT/UPDATE/DELETE) published per-table (`PUBLICATION`) and applied by subscribers
  (`SUBSCRIPTION`). Works across versions/platforms and can be filtered/transformed, at the
  cost of higher overhead and no DDL replication.
- **Declarative partitioning.** Since PostgreSQL 10, tables can be partitioned by **RANGE,
  LIST, or HASH**, with automatic **partition pruning** in the planner and (later)
  partition-wise join and aggregate. Partitioning is a *table* concept layered over the same
  heap/index primitives — evidence that a physical record format can be independent of its
  partition placement, which ReduntDB generalizes with virtual partitions (ADR-007).
- PostgreSQL's replication is **primary-driven, single-writer**: there is no built-in
  multi-writer consensus layer.

## 8. Consistency model

- Within a single node, PostgreSQL offers **strong serializable-able** semantics with a
  well-defined snapshot model.
- Physical replicas are **eventually consistent by default** (async) or **synchronously
  acknowledged** (sync), but are read-only.
- Logical replication is **eventually consistent**, with per-subscription ordering but no
  global transaction atomicity across subscribers by default.
- There is no built-in notion of a "configurable freshness contract" on derived data; that
  is an application concern. ReduntDB makes this explicit (overview §3.3).

## 9. Known performance bottlenecks

- **Heap bloat & vacuum pressure.** MVCC row-version accumulation causes table/index bloat;
  autovacuum can lag behind write rates, and long transactions delay cleanup. This is the
  canonical argument for LSM or version-chain designs.
- **`UPDATE` = write new version + update all indexes** (except HOT cases) → high write
  amplification with many indexes.
- **XID wraparound** forces periodic freezing work.
- **Full-page writes** increase WAL volume after checkpoints.
- **Process-per-connection** limits connection scalability and favors pooling middleware.
- **Planner misestimation** (correlated columns, stale statistics) can choose poor plans.
- **BRIN usefulness** depends entirely on physical correlation; **GIN** has slower writes
  due to pending-list maintenance.

## 10. Which concepts ReduntDB should ADOPT (and why)

- **Clean separation of storage / indexes / transactions / execution.** This is the single
  most important lesson: the heap, the index access methods, the MVCC transaction layer, and
  the planner/executor are independent subsystems communicating through stable interfaces.
  ReduntDB applies the same layering around the `StorageEngine`/`Index` traits (ADR-001,
  ADR-004).
- **Index access methods as pluggable traits** (B-tree, hash, GIN, GiST, BRIN as classes of
  behavior). ReduntDB's modular `Index` trait (ADR-004) is the direct analog, scoped to
  Phase 0 types.
- **WAL + checkpointing + torn-page protection + LSN redo.** ReduntDB's WAL design
  (ADR-005: length-prefixed, CRC-protected frames, torn-tail recovery) follows the same
  proven structure.
- **TOAST-style large-value overflow** — out-of-band storage for oversized values (§9.1).
- **Visibility-map-driven index-only scans** — the idea that a secondary structure can answer
  a query without touching the record if freshness is known; conceptually close to ReduntDB's
  covering/ordered indexes and projection freshness tracking.
- **Partial and expression indexes** — indexing only relevant subsets and computed
  expressions reduces cost; adoptable for projections and filtered predicates.
- **BRIN's principle** for naturally ordered data (e.g. time-sortable UUIDv7 ranges):
  cheap block-range summaries as a complement to B-trees.
- **JSONB's decomposed field encoding** as the model for ReduntDB's bounded `JSON(n)` field
  type (ADR-003): JSON is a typed value, not the record.

## 11. Which concepts ReduntDB should AVOID (and why)

- **Relational-first modeling** — mandatory normalized tables, foreign keys, and enforced
  referential integrity as the foundation (explicitly excluded by ReduntDB principle 1–4).
- **In-heap MVCC row versions with aggressive bloat and vacuum.** ReduntDB uses snapshot
  version chains under a storage engine (ADR-005) rather than in-place heap tuple versioning
  with a separate vacuum subsystem.
- **Process-per-connection** as the concurrency unit; ReduntDB targets shard-per-core threads
  with shared-nothing ownership (ADR-008).
- **Single-writer primary as the only scaling axis.** ReduntDB plans per-partition Raft
  groups (RF=3) rather than one WAL-streamed primary (ADR-007).
- **JOIN-heavy planning as the default execution strategy** for denormalized reads;
  ReduntDB prefers physical projections and query-backed fields.
- **Row locking with a heavyweight global lock manager** in the common write path; prefer
  optimistic conflict detection and abort/retry (ADR-005).

## Implications for ReduntDB

- PostgreSQL's contribution is **architectural separation**: storage, indexes, transactions,
  and execution are independent and interoperate through interfaces. ReduntDB adopts this
  layering (ADR-001 storage trait, ADR-004 index trait, ADR-005 MVCC+WAL, a discrete query
  layer) while rejecting the relational assumptions layered on top.
- **WAL + checkpointing** is a proven durability backbone reused directly for ADR-005;
  PostgreSQL's torn-page and redo-point handling inform ReduntDB's CRC-framed WAL and
  torn-tail recovery.
- **TOAST and JSONB(decomposed)** validate ReduntDB's decision to keep large values
  out-of-band and to treat JSON as one bounded field type (ADR-003), not the encoding.
- **Index access methods, partial/expression indexes, and BRIN** are directly adoptable into
  ADR-004's modular index design and pair naturally with UUIDv7's time-sortability (ADR-002)
  for range/block summaries.
- The vacuum/bloat and process-per-connection models are the two clearest things to **avoid**;
  they motivate ReduntDB's storage-abstracted MVCC (ADR-001/005) and shard-per-core execution
  (ADR-008).

## References

- PostgreSQL Documentation (official home): https://www.postgresql.org/docs/
- PostgreSQL MVCC and concurrency control: https://www.postgresql.org/docs/current/mvcc.html
- PostgreSQL Write-Ahead Logging and reliability: https://www.postgresql.org/docs/current/wal.html , https://www.postgresql.org/docs/current/wal-internals.html
- PostgreSQL index types (B-tree, Hash, GIN, GiST, SP-GiST, BRIN): https://www.postgresql.org/docs/current/indexes-types.html
- PostgreSQL logical replication and logical decoding: https://www.postgresql.org/docs/current/logical-replication.html
- PostgreSQL declarative partitioning: https://www.postgresql.org/docs/current/ddl-partitioning.html
- PostgreSQL JSON types (JSONB): https://www.postgresql.org/docs/current/datatype-json.html
- PostgreSQL parallel query: https://www.postgresql.org/docs/current/parallel-query.html
- The Internals of PostgreSQL — Hironobu Suzuki: https://www.interdb.jp/pg/
- Ports, D. R. K., & Grittner, K. — *Serializable Snapshot Isolation in PostgreSQL*, VLDB 2012.
- Berenson, H., Bernstein, P., Gray, J., Melton, J., O'Neil, E., & O'Neil, P. —
  *A Critique of ANSI SQL Isolation Levels*, SIGMOD 1995.
- Lehman, P. L., & Yao, S. B. — *Efficient Locking for Concurrent Operations on B-Trees*,
  ACM TODS 1981.
