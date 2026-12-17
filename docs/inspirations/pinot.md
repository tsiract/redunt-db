# Apache Pinot — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8. This
> document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> Pinot is ReduntDB's most relevant **analytics/projection** reference alongside
> Materialize. Read it together with **ADR-006 (projection engine)**. The central
> questions: *how do immutable, columnar, pre-aggregated segments make analytics fast and
> simple to reason about, and how does a system ingest continuously-changing data into an
> otherwise-immutable store?*

---

## 1. What problem it solves

Apache Pinot is a **real-time distributed OLAP datastore** for **high-throughput, low-
latency, user-facing analytics**: interactive dashboards, anomaly detection, and
"slice-and-dice" queries over data that is still arriving. The problem it solves:

- **Answer analytical queries (filter + group-by + aggregate) in real time** over data
  that is both **streaming (fresh)** and **historical (batch)**, with high concurrency and
  low per-query latency.
- **Unify real-time and offline data** into one queryable model rather than maintaining
  two separate systems (a streaming store and a batch warehouse).
- **Precompute aggressively** so that even heavy aggregations are answered from compact,
  pre-aggregated structures rather than by scanning raw rows.

For ReduntDB, Pinot is instructive because its **segments are conceptually persistent,
pre-computed read models** — the same role ReduntDB projections play (ADR-006) — and its
**segment immutability** is the mechanism that makes those read models cheap and simple.

---

## 2. Fundamental data model

- **Tables of rows**, with a defined schema (dimensions, metrics, and a time column).
  Unlike a document store, Pinot assumes a **known, relatively stable schema** — it is a
  columnar analytics system, so it needs typed columns up front.
- **A table is a collection of immutable segments.** A segment is the unit of storage,
  indexing, replication, and pruning. Rows live inside segments; there is no row-level
  update to a segment.
- **Two table "modes", unified by the segment abstraction:**
  - **Offline (batch) table** — segments built from immutable batch data (e.g. via a
    Spark/MapReduce job) and pushed to the cluster.
  - **Real-time table** — segments continuously built from a streaming source (Kafka,
    Kinesis, Pulsar).
  - A **hybrid/unified table** presents offline + real-time as a single logical table to
    the query layer (a lambda-style architecture: batch and speed layers reconciled by the
    query, and by segment retention as streaming data ages out into batch).
- **Dimension vs metric.** Columns are classified as dimensions (group/filter), metrics
  (aggregate), and time (for range/retention). This classification drives indexing and
  pre-aggregation choices.
- **Primary key / upsert.** Newer Pinot supports **upsert** tables: a primary key column
  identifies rows, and a streaming update replaces the prior row for that key (see §3).
  This is the closest Pinot gets to mutable, identity-bearing records — but it is a
  special mode layered on an immutable-segment store.

Whereas ReduntDB's base records are **flat, identity-bearing, and independently indexed**
(ADR-002/003/004), Pinot's base unit is an **immutable, schema-typed, column-oriented
segment**. The overlap is precisely the **derived/read-model** layer, not the record layer.

---

## 3. Physical storage architecture

- **Columnar, immutable segments.** Each segment stores data **column by column** with:
  - **Forward index** — per column, value by document ID (the column's raw/logical values).
  - **Dictionary encoding** — most columns are dictionary-encoded (store unique values +
    integer codes) to compress and to make filtering/indexing cheap. High-cardinality
    columns may use raw (non-dictionary) encoding.
  - **Compression** — dictionary + bit-packing + per-column compression.
- **Real-time segment building.** A server consumes events from a stream and builds
  **mutable "consuming" segments in memory**; at row-count/time thresholds the consuming
  segment is **sealed ("completed")** and moved to durable segment storage. This is the
  mechanism for ingesting continuously-changing data into an immutable store.
- **Segment lifecycle:**
  - *Real-time:* small, frequently-sealed segments accumulate from the stream.
  - *Compaction/merge:* background tasks merge small segments into larger ones to bound
    per-segment overhead.
  - *Retention:* time-based retention deletes old segments.
  - *Upsert:* updates for a key are applied by consulting a primary-key mapping (and, in
    some designs, by rewriting affected segments via minion jobs); the older version is
    superseded. This is expensive relative to append-only ingestion.
- **Deep storage.** Completed segments are typically persisted to a deep store (e.g. object
  storage) and served to servers from there.

---

## 4. Indexing architecture

Pinot builds **multiple index types**; which are built is declared per column.

| Index | Purpose | Notes |
|-------|---------|-------|
| **Forward index** | Retrieve a column's value by document ID | Always present; foundational |
| **Inverted index** | Fast filtering (value → doc IDs), bitmap-based | For equality/`IN` predicates |
| **Sorted index** | Range/ordered access on a single column | Column stored in sorted order |
| **Range index** | Range predicates for high-cardinality columns | Complements dictionary ranges |
| **Star-tree index** | **Pre-aggregated** multidimensional cube over dimension combinations | Enables fast group-by/aggregate via pruning; costs build time and space |
| **Bloom filter** | Fast negative membership checks | Prunes non-matching segments/values |
| **Text (Lucene) index** | Full-text search | Separate engine per column |
| **Geospatial (H3)** | Spatial filtering | Cell/grid decomposition |
| **JSON index** | Index into semi-structured JSON | For flexible attributes |
| **Timestamp index** | Time-based pruning/filtering | Aligns with retention |

- **Pre-aggregation is the headline idea.** The **star-tree** stores pre-computed
  aggregate values for combinations of dimension values, so a `GROUP BY` over those
  dimensions is answered by walking a small pre-aggregated tree instead of scanning rows.
  This is the analytics analog of a physical projection that stores aggregates.
- **Immutability makes indexing cheap and simple.** Because segments never change in place,
  every index is built **once** at segment-build time; no index needs concurrent
  maintenance, no index rebuilds are triggered by updates, and reads need no locking.
- **This contrasts sharply with ReduntDB's live indexes (ADR-004)**, which *are* maintained
  incrementally at commit time over mutable records. Pinot "buys" index simplicity by
  making the underlying data immutable; ReduntDB cannot do that for source records but
  **can** for projections (see §10).

---

## 5. Transaction guarantees

- **Pinot is not an OLTP transaction system.** It provides **no multi-row ACID
  transactions** in the operational-database sense. Its guarantees are those of an
  analytics store: eventually/consistently *visible* data, not serializable mutation.
- **Segment-level atomicity.** A segment is built off-line from a consistent input and
  then **atomically published** to the cluster; queries either see the whole segment or
  not at all. Segment replacement (compaction, upsert rewrite) swaps segments atomically.
- **Ingestion offsets / exactly-once-ish.** Real-time ingestion tracks stream offsets and
  can resume; the streaming source (Kafka) provides the ordering and durability, and
  idempotent segment completion prevents duplicates for completed data.
- **The transferable idea:** treat a **derived dataset as atomically-swappable immutable
  units** rather than as rows mutated in place. ReduntDB's projection maintenance can
  publish projection-state updates atomically (ADR-006 `SYNC ATOMIC`) and can treat
  rebuilds as versioned swaps.

---

## 6. Concurrency model

- **Reads dominate and are lock-free.** Immutable segments mean concurrent queries never
  conflict with each other or with writes to other segments; there is no MVCC needed for
  reads over a segment. Concurrency control is essentially *segment assignment* and
  *segment lifecycle*, not per-row locking.
- **Servers are the execution unit.** Each server hosts a set of segments and executes
  query fragments over them; the broker fans out and merges. Parallelism is **intra-query
  (across segments/servers)** rather than a shared-mutable-state concurrency model.
- **Background (minion) tasks** do compaction/merge/reingestion/upsert maintenance
  asynchronously, off the query path.
- **Contrast with ReduntDB (ADR-008):** ReduntDB needs **MVCC + optimistic concurrency over
  mutable source records** (ADR-005), which Pinot avoids entirely by immutability. The
  lesson for ReduntDB projections is that **derived data can be made append/segment-like**,
  sidestepping most concurrency control on the read model.

---

## 7. Distribution and replication model

Pinot has a **role-based distributed topology** (a control plane + a data plane):

- **Controller** — owns cluster/table metadata, segment assignment, and table
  configuration; leader election via ZooKeeper. (Control plane.)
- **Broker** — receives queries, **prunes** segments using their metadata, scatters
  fragments to servers, and **merges** results. (Query routing/merge.)
- **Server** — hosts segments (offline and real-time), executes query fragments, and
  consumes streams for real-time tables. (Data plane / execution.)
- **Minion** — runs background segment tasks: segment generation, **merge/compact**,
  purge, re-ingestion, and upsert maintenance.
- **ZooKeeper** — coordination and state.
- **Tenant-based isolation** — brokers and servers are tagged by tenant so workloads are
  resource-isolated.

- **Replication** is **segment-level**: a segment is replicated to multiple servers for
  availability; the controller tracks which servers hold which segments. There is no
  per-partition consensus log over the data — availability is by segment replication and
  reassignment.

- **ReduntDB parallels and divergences (ADR-007):** Pinot's clean **control-plane vs
  data-plane** split matches ReduntDB's intent. But ReduntDB needs **per-partition Raft**
  with ownership epochs for *mutable* records, whereas Pinot replicates immutable segments
  and re-derives/rebuilds on failure — a simpler model available only because segments are
  immutable and largely reproducible from the stream.

---

## 8. Consistency model

- **Visibility-based, not transactional.** Real-time data becomes queryable when the
  consuming segment is made queryable; there is a **small, configurable delay** between
  event arrival and visibility. Upsert visibility is similarly lagged.
- **No global snapshot / serializable read.** Queries see a consistent-enough view over the
  currently-published segments; the system trades strict transactional semantics for
  freshness-with-low-latency.
- **Reproducibility from the log.** Because real-time segments derive from an ordered
  stream, a segment can be **rebuilt** from the stream (re-ingestion) — a form of "recovery
  by reconstitution," similar to Materialize's reconstruction from persisted inputs.
- **Transferable idea:** expose freshness explicitly. Pinot's "data becomes visible when a
  segment is published" is exactly the **lag/is-stale metadata** ReduntDB must surface
  (ADR-006: never report a projection as current when it is stale).

---

## 9. Known performance bottlenecks

- **Segment build / seal cost.** Frequent sealing and index building consume CPU; too many
  small segments raise per-segment overhead (addressed by compaction/merge).
- **Star-tree build time and space.** Pre-aggregation is powerful but the star-tree can be
  expensive to build and can consume substantial storage; breadth/combination explosion is
  a real cost, so star-tree scope must be chosen carefully.
- **Upsert overhead.** Upserting over immutable segments forces primary-key lookups and, in
  some cases, segment rewrites — much costlier than append-only ingestion.
- **High-cardinality columns.** Dictionaries and inverted indexes degrade on very
  high-cardinality columns; raw encoding or range indexes help but cost space.
- **Scatter-gather cost.** Queries that cannot be pruned touch many segments/servers,
  multiplying tail latency; good segment metadata/pruning is essential.
- **Real-time skew.** Uneven stream partitions or hot keys can skew consuming-segment load.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **Derived data as immutable, atomically-published units.** ReduntDB projections should be
  publishable as **versioned, atomically-swappable** states (ADR-006 `SYNC ATOMIC`), and
  rebuilds should be versioned swaps, not in-place mutation. This makes projection reads
  lock-free and simplifies concurrency.
- **Pre-aggregation for computed projection fields.** The **star-tree** idea maps directly
  onto ReduntDB's `COMPUTED` projection fields (ADR-006): maintain **incremental
  aggregates** keyed by dimension combinations so that aggregate reads don't scan the
  source. Take the *idea* (pre-aggregated state), implement it incrementally for the
  declared dimensions — not as a separate batch cube.
- **Incremental segment building ⇒ incremental projection maintenance.** Pinot's consuming
  → sealed segment lifecycle is a template for **incremental** projection growth: apply
  changes to a small mutable state, seal/publish periodically. This is the ASYNC/DEFERRED
  mode (ADR-006).
- **Minion-style background maintenance workers.** ReduntDB's projection workers
  (ASYNC/DEFERRED) are exactly Pinot minions: asynchronous, off the write path, doing
  maintenance/compaction (ADR-006/008).
- **Column classification (dimension/metric/time) as a design cue.** Classifying projection
  fields helps decide what to index, what to aggregate, and how to bound state.
- **Segment/table-level metadata for pruning.** Rich per-object metadata (min/max,
  cardinality) enables cheap pruning; ReduntDB should keep similar metadata for projection
  pruning and index selection.
- **Control-plane/data-plane separation** (Controller vs Server) matches ADR-007.
- **Explicit freshness/visibility semantics.** Publish-then-queryable with an explicit lag
  is the honest staleness model ReduntDB must expose (ADR-006).

---

## 11. Concepts ReduntDB should AVOID (and why)

- **Assuming a fixed, typed schema at write time.** Pinot needs a known schema to be
  columnar; ReduntDB is schema-flexible with a typed flat record and a bounded `JSON(n)`
  field (ADR-003). Do not force up-front column typing onto source records.
- **Immutable-only base storage.** Pinot's immutability is a superpower for analytics but
  unusable for primary records, which must be updated transactionally (ADR-005). Only the
  *projection* layer may exploit immutability.
- **No real transactional guarantees / visibility-only consistency for source writes.**
  ReduntDB's source writes need snapshot isolation with rollback/retry (ADR-005);
  visibility-based semantics are acceptable only for **derived** data, and only if lag is
  explicit (overview §3.3).
- **Upsert-by-rewrite as a general update path.** Rewriting/merging segments to apply
  updates is expensive and inappropriate for ReduntDB's mutable records; ReduntDB should
  use MVCC versioning for updates (ADR-005) and reserve segment/version swaps for
  projections.
- **Unbounded star-tree breadth.** Pre-aggregation over too many dimension combinations
  explodes in build time and space; ReduntDB must bound the dimension set for computed
  projection fields and expose the cost (ADR-006).
- **Forcing a columnar/analytics layout onto the OLTP record path.** ReduntDB's base
  records are row-oriented flat records; columnar layout belongs to derived analytics
  projections, not the source store.
- **Scatter-gather over many small objects as the default read path.** For ReduntDB's
  point and range reads, per-partition indexes + colocation (ADR-007) should avoid
  broad fan-out; reserve wide fan-out for analytical projection queries.

---

## Feature-by-feature analysis

| Mechanism | What it is | Verdict | Rationale for ReduntDB |
|-----------|------------|---------|------------------------|
| OLAP real-time + offline (lambda-ish) segments | Batch segments + streaming segments unified into one table | **Adapt** | Adopt the "unify derived history + fresh deltas behind one query surface," but for **projections** (ADR-006), not as the base record model. |
| Columnar storage | Column-major, dictionary/compressed segments | **Adapt** | Columnar layout is ideal for **analytics projections**; keep base records row-oriented flat records (ADR-003). |
| Star-tree (pre-aggregation) | Pre-computed aggregates over dimension combinations | **Adopt (idea)** | Maps to `COMPUTED` projection fields (ADR-006): maintain incremental aggregates keyed by declared dimensions; bound the dimension breadth. |
| Inverted / range indexes | Bitmap and ordered indexes for filtering | **Adapt** | ReduntDB's Phase 0 `OrderedIndex`/`HashIndex` (ADR-004) cover equality/range; inverted/bitmap are roadmap items for analytics projections. |
| Real-time consumption from streams | Servers consume Kafka/Pulsar, build consuming segments | **Adapt** | The commit-log → change-event → projection-worker pipeline (ADR-006) is the analog; keep source writes transactional, feed projections from the log. |
| Incremental segment building | Mutable consuming segment → sealed immutable segment | **Adopt (idea)** | A template for ASYNC/DEFERRED projection maintenance: accumulate into mutable state, seal/publish periodically, keeping reads lock-free. |
| Upsert | Primary-key updates over immutable segments (via mapping/rewrite) | **Adapt / Avoid** | Adopt *primary-key identity* thinking (already core via UUIDv7, ADR-002); avoid rewrite-based upsert — use MVCC for source updates (ADR-005). |
| Broker/server/minion topology | Control plane + query routing + execution + background tasks | **Adopt (structure)** | Matches ADR-007's control-plane/data-plane split; minion-style workers match projection workers. ReduntDB still needs per-partition Raft for mutable records. |
| Pre-aggregation + segment immutability simplify analytics | Build-once indexes, lock-free reads | **Adopt (principle)** | The core lesson: derived data made immutable/versioned is far cheaper to index and query — apply to projections (ADR-006), never to source records. |

---

## Implications for ReduntDB

- **ADR-006 (Projection engine) — the primary tie-in.** Pinot is a working proof of the
  core ReduntDB projection idea at scale:
  - Projections behave like **segments**: derived, pre-computed, independently indexed,
    versioned, and atomically publishable → supports `SYNC ATOMIC` (shared transaction
    boundary) and **versioned rebuilds**.
  - **Incremental segment building** is the model for `SYNC ASYNC`/`SYNC DEFERRED`:
    accumulate deltas into a small mutable state and seal/publish, keeping reads lock-free.
  - **Star-tree pre-aggregation** is the blueprint for `COMPUTED` projection fields:
    maintain incremental aggregates over declared dimensions and **bound the breadth**.
  - **Publish-then-queryable with explicit lag** is exactly ReduntDB's "never report a
    projection as current when it is stale" rule (overview §3.3).
- **ADR-001 (Storage):** projections and source records share storage primitives, but only
  projections may adopt immutable/segment-style organization; the source store stays a
  mutable ACID KV substrate.
- **ADR-004 (Indexing):** Pinot shows the value of filtering/aggregation indexes on
  derived data; ReduntDB keeps Phase 0 to hash + ordered indexes and treats
  inverted/bitmap/star-tree as roadmap for analytics projections.
- **ADR-005 (Transactions):** Pinot's visibility-only consistency is acceptable **only**
  for derived data; source writes remain snapshot-isolated with rollback/retry.
- **ADR-007 (Partitioning) / ADR-008 (Concurrency):** adopt the control-plane/data-plane
  split and background maintenance workers, but keep per-partition Raft and shard-per-core
  execution for the mutable record store — Pinot's simpler segment replication works
  because its data is immutable and reproducible, which ReduntDB's records are not.

---

## References

- Apache Pinot documentation (official): https://docs.pinot.apache.org/
- Pinot architecture (controller/broker/server/minion, segments):
  https://docs.pinot.apache.org/basics/architecture
- Pinot indexing (forward, inverted, sorted, range, **star-tree**):
  https://docs.pinot.apache.org/basics/indexing
- Pinot real-time tables and stream ingestion:
  https://docs.pinot.apache.org/basics/data-import/pinot-stream-ingestion
- Pinot upsert: https://docs.pinot.apache.org/basics/data-import/upsert
- Pinot query language (PQL) and SQL support:
  https://docs.pinot.apache.org/users/user-guide-query/pinot-query-language
- Pinot segment retention / merge (minion tasks):
  https://docs.pinot.apache.org/basics/concepts/components#minion
- Apache Pinot source repository: https://github.com/apache/pinot
