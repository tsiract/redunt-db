# ClickHouse — Research Deep-Dive

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8
> (ClickHouse). This document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> ClickHouse is the reference for **column-oriented analytics at extreme scan throughput**:
> append-heavy ingest, background merges, sparse indexing, vectorized execution, and
> on-the-fly materialized views with aggregating combinators. It is the clearest study of
> *why columnar storage plus vectorization wins for aggregation and loses for point update* —
> directly relevant to ADR-004 (indexes), ADR-006 (projections), and the storage-engine
> comparison (ADR-001).

---

## 1. What problem it solves

ClickHouse solves **interactive analytics over very large, append-mostly datasets**: scan
billions of rows and compute aggregations in sub-second-to-seconds time, on commodity
hardware, with high compression. It optimizes for:

- **Columnar scans** — read only the columns a query touches, not whole rows.
- **Compression** — similar adjacent values compress far better column-wise than row-wise.
- **SIMD / vectorized execution** — process values in batches to saturate CPU pipelines.
- **Append throughput** — inserts accumulate into immutable parts merged in the background.
- **Real-time analytics** — data is queryable immediately after insert, and materialized
  views can roll up aggregate state incrementally.

It explicitly does **not** try to be a general OLTP engine: single-row updates and deletes,
frequent small writes, and high-concurrency point reads are outside its design envelope.

---

## 2. Fundamental data model

- **Relational tables, column-oriented.** Tables have typed columns; the model is SQL-like
  (SELECT with filtering, GROUP BY, JOINs of limited shape), but storage is **columnar**.
- **Rich column types** for analytics: numeric types, arrays, tuples, nested structures,
  `LowCardinality`, maps, and NULL-able variants.
- **No enforced primary-key uniqueness.** The primary key is an **ordering/skipping key**,
  not a uniqueness constraint; duplicates are allowed and expected.
- **Append-oriented semantics.** Inserting produces new data; `UPDATE`/`DELETE` are
  implemented as **mutations** that rewrite affected parts asynchronously, not as in-place
  edits. This is a fundamental divergence from a row-store/OLTP model.
- **Everything is a table engine.** A table's behavior (plain `MergeTree`, `Replacing`,
  `Summing`, `Aggregating`, `Collapsing`, `Distributed`, etc.) is chosen by its engine,
  which determines how merges and queries interpret rows.

---

## 3. Physical storage architecture

- **MergeTree family.** The core engine family stores data in **parts**: each insert
  (roughly one per `INSERT` statement / block) becomes a new immutable, **sorted part**
  ("data part"). Data within a part is sorted by the table's sorting key.
- **Parts on disk.** A part is a directory: one file per column (plus `.idx`/`.mrk` mark
  files), each column split into **granules** (blocks of rows, default ~a few thousand rows)
  with a mark per granule. A `checksums` file and compressed blocks round out the layout.
- **Background merges.** A background thread pool **merges** small parts into larger ones,
  restoring sort order and bounding the number of parts. Reads must consider the set of
  current parts; merges keep that set small. `MergeTree` variants apply merge-time semantics
  (dedup last, sum, keep aggregate state, collapse).
- **Compression codecs.** Each column chooses a codec — general-purpose (LZ4 default, ZSTD)
  plus specialized transforms (Delta, DoubleDelta, Gorilla, T64) tuned to the value
  pattern. Codec choice is a per-column storage decision that materially affects size and scan
  speed.
- **TTL and partition pruning.** Data can be partitioned by an expression (e.g. month) and
  expired by TTL; dropping a whole partition is cheap, while row-level TTL rewrites parts.
- **Mutation cost.** `ALTER ... UPDATE/DELETE` schedules a **mutation** that rewrites
  matching parts; it is asynchronous, destructive to immutability, and expensive at scale.

---

## 4. Indexing architecture

- **Sparse primary index.** The table's "primary key" defines sort order; ClickHouse keeps a
  **sparse index** mapping sort-key values → granule positions (roughly one entry per
  granule, not per row). A point/range lookup binary-searches this small index and then
  scans the located granule(s). It cannot do random point lookups — it *prunes* granules.
- **Data skipping indexes.** Secondary, per-part indexes that let the engine skip granules
  that cannot match a predicate:
  - **min-max** — per-granule min/max per column.
  - **set** — explicit value set per granule.
  - **bloom filter** / **ngrambf** / **tokenbf** — probabilistic membership for equality
    and (n-gram) substring predicates.
  Skipping indexes trade index size and merge cost for fewer scanned granules; they are
  **advisory prune filters**, not exact indexes.
- **Projections.** A projection stores an **alternative physical layout** of the same table
  (different sort order and/or pre-aggregated columns) that the planner can transparently
  select. This is the closest ClickHouse concept to ReduntDB's first-class physical
  projections (ADR-006).
- **No unique/foreign-key indexes, no general B-tree point index.** Access paths are
  scan-and-prune by design.

---

## 5. Transaction guarantees

- **No general ACID transactions.** There is no cross-table or cross-partition transaction.
- **Insert atomicity.** A single `INSERT` into a `MergeTree` is atomic at the part level —
  a query sees either the whole inserted block or none of it — but this is part atomicity,
  not a multi-statement transaction.
- **Mutations are not transactions.** An `UPDATE`/`DELETE` mutation is asynchronous and
  eventually applied; concurrent mutations on the same part are serialized per part.
- **Limited recent additions.** Later versions add limited transactional/atomicity features
  (e.g. atomic multi-statement blocks and experimental transaction support) but the core
  engine remains non-transactional in the OLTP sense.
- Contrast with ADR-005: ReduntDB needs MVCC snapshot isolation and a WAL for **source**
  records; ClickHouse's part-atomic, mutation-based model is suitable only for append-only
  derived/analytical data.

---

## 6. Concurrency model

- **INSERT appends parts.** Concurrent inserts create separate parts; no row locks.
- **Reads see a consistent set of parts.** A query takes a snapshot of the current parts
  list (a versioned reference), so a long scan is unaffected by merges/inserts happening
  concurrently.
- **Merges run in the background.** A pool of merge threads continuously merges parts;
  merges are independent of query execution.
- **Vectorized, parallel execution.** Queries are executed in **blocks/vectors** (columns as
  arrays) with SIMD-friendly operators, and are parallelized across threads and parts. There
  is no per-row interpreter loop on the hot path.
- **Coordination for replication** uses a consensus store (ZooKeeper, or the built-in
  ClickHouse Keeper) per replicated table — coordination is out of the data path but still a
  dependency for replicated inserts.

---

## 7. Distribution and replication model

- **Sharding.** A `Distributed` table engine presents many local shards (potentially across
  nodes) as one logical table; queries fan out to shards, execute locally, and merge results.
  A **sharding key** decides which shard receives a row.
- **Replication.** `ReplicatedMergeTree` replicates parts across replicas, coordinated
  through the consensus store. Replication happens at the **part** granularity via a log of
  merge/replication operations.
- **Single-replica inserts by default.** Unless quorum inserts are requested, only one
  replica receives each insert and replication propagates it asynchronously — so replicas
  are **eventually consistent**.
- **`insert_quorum`** and related settings can require acknowledgment from multiple replicas
  for a stronger durability/visibility guarantee, but this coordinates per insert, not a
  global transaction.
- **DDL propagation.** `ON CLUSTER` statements distribute schema changes; topology is not a
  single automatically-rebalanced ring (unlike Cassandra/Scylla).

---

## 8. Consistency model

- **Eventually consistent replication.** Replicated parts propagate asynchronously; a query
  on a lagging replica may not see recent inserts. `insert_quorum` and `select_sequential_
  consistency` narrow the window but do not make the system globally strongly consistent.
- **No cross-shard or cross-table transactions**, hence no snapshot isolation across the
  cluster.
- **`ReplacingMergeTree` / `AggregatingMergeTree` are "eventually correct".** Deduplication
  and aggregate collapse happen only at merge time, so query-time results may include
  not-yet-merged duplicates unless `FINAL` is used (which forces merge-time semantics at
  query cost).
- **`FINAL` and dedup are query-time compensations** for the fact that storage is not
  reconciled transactionally.
- The result: ClickHouse favors **freshness-of-availability and scan throughput** over
  strong consistency — the inverse of ReduntDB's source-record requirement.

---

## 9. Known performance bottlenecks

- **Point updates/deletes are expensive.** Mutations rewrite whole parts asynchronously;
  frequent small `UPDATE`/`DELETE` degrade badly — the core reason it is not an OLTP engine.
- **"Too many parts" problem.** Very frequent tiny inserts create many small parts and can
  overwhelm merges; the engine asks for larger, batched inserts.
- **Join limitations.** Joins are memory-heavy and shape-limited; large distributed joins
  are a known weak spot.
- **Low-concurrency point queries.** The engine is optimized for a few large scans, not
  thousands of tiny concurrent point lookups.
- **Mutable replication via a consensus store.** The coordination dependency adds operational
  surface and a serialization point for replicated inserts.
- **Eventual consistency of replicated merges.** Visible state (dedup, aggregation,
  replication) can lag and require `FINAL`/quorum to compensate.
- **Merge I/O amplification.** Background merges rewrite data repeatedly; write amplification
  and disk I/O are the price of immutable parts.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **Column-oriented physical projections (ADR-006).** A columnar layout per projection is
  exactly the right read model for aggregation-heavy queries over flat records; ReduntDB's
  projections can store columns of derived fields efficiently.
- **Vectorized execution over column blocks (ADR-008).** Processing arrays of values with
  SIMD-friendly operators is central to efficient multicore use; ReduntDB should batch
  within a shard rather than interpret row-by-row.
- **Compression codecs per column.** Choosing codecs by value pattern (Delta, Gorilla, ZSTD)
  is a strong lever for projection storage size and scan speed.
- **Sparse index + granules as a *scan-pruning* mechanism (ADR-004).** A sparse, granule-
  aligned index is a complementary index type alongside hash/B-tree — ideal for range and
  aggregate scans, not point lookups.
- **Data skipping indexes (min-max, set, bloom) as advisory prune filters (ADR-004).** These
  are cheap secondary structures that reduce scanned granules; a useful addition to
  ReduntDB's independent-index subsystem.
- **Materialized views + `AggregatingMergeTree` for incremental aggregates (ADR-006).**
  Maintaining partial aggregate state that merges combine is a direct template for
  ReduntDB's `COMPUTED AGG(...)` projection fields maintained incrementally.
- **The `projections` idea (alternative physical layout the planner selects).** This is the
  closest industry precedent for ReduntDB's first-class physical projections.
- **Append + background merge (LSM-like) model.** Relevant to the ADR-001 storage-engine
  comparison for append-heavy projection storage.

## 11. Concepts ReduntDB should AVOID (and why)

- **Non-transactional, mutation-based updates.** ADR-005 requires MVCC snapshot isolation
  and a WAL for source records; rewriting parts asynchronously is the opposite of a
  transactional update path.
- **No point-update / no fine-grained delete.** ReduntDB must support efficient single-record
  updates and deletes on source records; the "mutations rewrite parts" model cannot be the
  source path.
- **Eventual consistency of replication for authoritative data.** ReduntDB's source data is
  strongly consistent via per-partition Raft (ADR-007); eventual part replication is only
  acceptable for derived projections.
- **The "too many parts" / small-insert failure mode.** ReduntDB must not let write volume
  fragment storage into an unmanageable part set; its storage substrate must bound this.
- **Sparse primary index as the primary point-lookup path.** ReduntDB's fast indexed reads
  (equality/point) need a real point-lookup index (hash/B-tree, ADR-004), not granule pruning.
- **Query-time `FINAL`/dedup compensations.** Correctness should be a property of maintained
  state, not a per-query workaround; projections must report their true freshness (ADR-006).
- **A mandatory network fan-out/shard-merge layer.** ReduntDB stays a modular monolith in
  Phase 1 (ADR-008); it should not require a distributed-table hop for ordinary reads.

---

## Feature-by-feature analysis

| ClickHouse mechanism | Verdict | One-line justification |
|----------------------|---------|------------------------|
| Column-oriented MergeTree storage | **Adopt (for projections)** | Ideal read layout for aggregation over flat records; unsuitable as the transactional source store. |
| Immutable parts + background merges | **Adapt** | Good append/compaction model for projection storage; not a transactional update path. |
| Sparse primary index + granules | **Adapt** | Excellent for scan pruning; complements, but does not replace, ADR-004 point indexes. |
| Data skipping indexes (min-max, set, bloom) | **Adopt** | Cheap advisory prune filters extend the independent-index subsystem (ADR-004). |
| Materialized views + `AggregatingMergeTree` | **Adopt** | Direct template for incrementally maintained `COMPUTED AGG(...)` projection fields (ADR-006). |
| Alternative-layout "projections" | **Adopt** | Industry precedent for first-class physical projections selected by the planner (ADR-006). |
| Per-column compression codecs | **Adopt** | A concrete lever for projection size and scan throughput. |
| Vectorized / SIMD block execution | **Adopt** | The right execution shape for multicore efficiency (ADR-008). |
| Distributed tables + sharding | **Avoid (for Phase 1)** | ReduntDB stays a modular monolith; avoid a mandatory shard-fan-out hop (ADR-008). |
| Asynchronous replicated part merges / eventual consistency | **Avoid (for source)** | Authoritative records need Raft-backed strong consistency (ADR-007); OK only for derived data. |
| Mutation-based UPDATE/DELETE (part rewrite) | **Avoid** | ReduntDB needs transactional, fine-grained updates/deletes (ADR-005). |
| Part-atomic insert, no real transactions | **Avoid (for source)** | Multi-statement MVCC snapshot transactions are required (ADR-005). |
| `FINAL` / query-time dedup compensations | **Avoid** | Freshness must be a maintained-state property with explicit lag, not a per-query fix (ADR-006). |
| Low-concurrency, few-large-scan execution bias | **Avoid** | ReduntDB targets fast indexed reads and many concurrent transactions, not just big scans. |

---

## Implications for ReduntDB

- **ADR-006 (Projections):** ClickHouse is the strongest reference for the *storage and read
  side* of projections — columnar layout, per-column codecs, incremental aggregate state
  (`AggregatingMergeTree`), and planner-selected alternative layouts map directly onto
  ReduntDB's first-class physical projections and `COMPUTED`/materialized fields.
- **ADR-004 (Indexing):** sparse granule indexes and data-skipping indexes are legitimate
  complementary index types; they should extend, not replace, ReduntDB's hash/ordered
  indexes, and they confirm that different access patterns warrant different independent
  index structures.
- **ADR-008 (Concurrency):** vectorized, batched execution is the concrete mechanism behind
  "efficient use of modern multicore hardware"; ReduntDB should process column blocks with
  SIMD-friendly operators inside each shard.
- **ADR-001 / ADR-003 (Storage):** the parts+merges (LSM-like) model is relevant for
  append-heavy projection storage, while its non-transactional nature argues against using it
  for the authoritative record store.
- **ADR-005 (Transactions):** ClickHouse is the counter-example that clarifies ReduntDB's
  boundary — analytics-style append/mutation semantics are fine for derived data but
  unacceptable for transactional source records.
- **ADR-007 (Partitioning):** ClickHouse's manual shard key + fan-out is a reminder that
  ReduntDB prefers automatic, node-count-independent partition placement (ADR-007) over an
  application-chosen sharding key.

---

## References

- ClickHouse documentation (home). https://clickhouse.com/docs
- ClickHouse — MergeTree engine family (parts, sorting key, merges, TTL).
  https://clickhouse.com/docs/en/engines/table-engines/mergetree-family/mergetree
- ClickHouse — A detailed guide to the sparse primary index (granules/marks).
  https://clickhouse.com/docs/en/optimize/sparse-primary-indexes
- ClickHouse — Data skipping indexes (min-max, set, bloom, ngrambf, tokenbf).
  https://clickhouse.com/docs/en/engines/table-engines/mergetree-family/mergetree#table_engine-mergetree-data_skipping-indexes
- ClickHouse — Materialized views.
  https://clickhouse.com/docs/en/sql-reference/statements/create/view#materialized-view
- ClickHouse — AggregatingMergeTree and aggregate function combinators (`-State`/`-Merge`).
  https://clickhouse.com/docs/en/engines/table-engines/mergetree-family/aggregatingmergetree
- ClickHouse — Replicated tables (`ReplicatedMergeTree`, Keeper, `insert_quorum`).
  https://clickhouse.com/docs/en/engines/table-engines/mergetree-family/replication
- ClickHouse — Distributed table engine (sharding and fan-out).
  https://clickhouse.com/docs/en/engines/table-engines/special/distributed
- ClickHouse — Column compression codecs.
  https://clickhouse.com/docs/en/sql-reference/statements/create/table#column_compression_codec
- Schulze, R. et al. *ClickHouse — Lightning Fast Analytics for Everyone.* PVLDB 2024.
  https://www.vldb.org/pvldb/vol17/p3731-schulze.pdf
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
