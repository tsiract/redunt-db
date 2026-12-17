# MongoDB — Architecture Deep Dive

> Scope: Phase 0 research for ReduntDB. This document studies MongoDB's internal
> architecture (not its marketing surface) to identify mechanisms worth adopting,
> adapting, or avoiding. It must remain consistent with the canonical decisions in
> `docs/plans/architecture/reduntdb-overview.md` (ADR-001..008).

## 1. What problem it solves

MongoDB is a general-purpose, document-oriented database built to let applications
store and query **schema-flexible, JSON-like records** without an up-front relational
schema, without mandatory normalization, and without mandatory foreign keys. It targets
developer velocity and horizontal scale: an application can persist a self-contained
object graph as a document and query it directly.

The problems it addresses are close to ReduntDB's positioning:

- Store application-shaped objects without forcing decomposition into normalized tables.
- Scale horizontally by sharding on a user-chosen key.
- Provide high availability through replica sets with automatic failover.

The key divergence from ReduntDB: MongoDB is **document-first and moderately B-tree-centric**,
whereas ReduntDB is **flat-record-first** with independently maintained physical projections
and per-partition storage that is deliberately decoupled from the record format.

## 2. Fundamental data model

MongoDB's data model is the **document**: an ordered set of field/value pairs, nested
recursively, stored as BSON.

- **BSON (Binary JSON)** is a length-prefixed binary encoding of a JSON-like tree. A
  document begins with an `int32` total byte length, contains a sequence of typed
  elements, and ends with a `0x00` terminator. Each element is `type_byte + cstring
  field_name + value`. BSON adds types JSON lacks: `ObjectId`, `Date`, `Decimal128`,
  `Binary`, `int32`/`int64`, `Timestamp`, `MinKey`/`MaxKey`, and others. Field names are
  stored **inside every document**, so long or repeated names cost space and the encoding
  is not columnar.
- **Objects are trees, not flat records.** A single document can embed subdocuments and
  arrays. There is no separate storage identity for a nested field; traversal is by path
  (`a.b.c`, `arr.0`).
- **Document identifiers.** Every document carries an `_id` field, indexed by default.
  If absent, the driver generates an **ObjectId**: a 12-byte value composed of a 4-byte
  Unix timestamp (seconds), a 5-byte per-process random value, and a 3-byte incrementing
  counter seeded randomly. ObjectIds are generated **client-side with no central
  allocator**, are globally unique in practice, and are *approximately* time-sortable
  (second granularity, random tie-break). This is the closest MongoDB analog to
  ReduntDB's UUIDv7 (ADR-002).
- **References are resolved by the application.** A field like `user_id` is just a value;
  MongoDB does not enforce it as a foreign key. `$lookup` performs joins at query time.

## 3. Physical storage architecture

MongoDB's default durable storage engine is **WiredTiger** (acquired by MongoDB in 2014).

- WiredTiger stores data in **B-trees** (commonly described as copy-on-write / no in-place
  page rewriting; pages are checkpointed rather than overwritten). Each collection and each
  index is materialized as WiredTiger tables, typically a set of `.wt` files.
- **Record encoding.** WiredTiger stores the BSON document payload as the leaf value,
  prefixed by internal metadata used for MVCC (`RecordId`, update chains). The BSON bytes
  are the source of truth; there is no separate decomposed column store.
- **Compression / checksums.** Block compression (e.g. Snappy by default, with zlib/zstd
  options), prefix compression, and CRC32C checksums are applied at the block level.
- **WiredTiger journal (WAL).** WiredTiger maintains its own write-ahead journal for
  crash recovery, independent of the replication oplog. Durability is governed by write
  concern `j:true` and journal commit interval settings.
- **Checkpoints.** WiredTiger periodically checkpoints B-tree state, creating a
  consistent on-disk point from which journal replay can recover. Checkpoints also let
  readers see a stable snapshot.
- **Cache / eviction.** WiredTiger manages its own in-memory cache with an eviction
  mechanism; when the cache is pressure-filled, it evicts clean pages and splits large
  pages. Eviction is a well-known source of latency spikes (see §9).
- **TOAST-like behavior:** unlike PostgreSQL, MongoDB does not automatically move large
  values out of band per-field; large embedded arrays simply make documents large, which
  is a documented anti-pattern (the 16 MB document size limit).

## 4. Indexing architecture

MongoDB indexes are **separate B-tree structures** stored by WiredTiger; a document does
not contain its index entries. This "indexes are independent structures" property directly
matches ReduntDB ADR-004.

Index types:

- **Default `_id` index** — unique, always present.
- **Single-field and compound B-tree indexes** — compound indexes obey the **ESR rule**
  (Equality, Sort, Range) for field ordering and support prefix scans on the leading fields.
- **Multikey indexes** — automatically generated when an indexed field is an array; MongoDB
  creates one index key per array element ("index explosion" for large arrays).
- **Partial (filtered) indexes** — index only documents matching a filter expression,
  reducing index size and write cost.
- **TTL indexes** — a background thread removes documents whose indexed date field is older
  than a configured expiry; TTL is a best-effort reaper, not a precise scheduler.
- **Wildcard indexes** — index all (or a selected set of) field paths, for querying
  arbitrary / schema-variable attribute names.
- **Text indexes** — tokenize string content for `$text` search, with stemming, stop
  words, and weights; a separate index type from B-tree ranges.
- **Geospatial indexes** — `2d` (planar) and `2dsphere` (spherical) indexes; use a
  geohash-like / S2-like cell decomposition for spatial queries.
- **Hashed indexes** — store a hash of the field, used mainly for hashed shard keys
  (even key distribution at the cost of losing range-scan support).
- **Sparse / unique** modifiers control which documents are indexed and enforce uniqueness.

**Query planning.** MongoDB uses a cost model combined with **plan racing**: for a query
with multiple candidate plans, the planner runs them in parallel over a trial period and
selects the plan that returns results with the least work ("multi-planner"). Plans are
cached (plan cache) and keyed on query shape; a plan can be invalidated when index/statistics
change. Execution distinguishes `COLLSCAN` (collection scan) from `IXSCAN` (index scan) and
can combine indexes via index intersection / union. This is analogous to the cost-based
planner ReduntDB will need (§7.2 of PLAN.md).

## 5. Transaction guarantees

- Historically, MongoDB provided **single-document atomicity**: a write to one document is
  atomic, but multi-document writes were not transactional across documents.
- Since MongoDB 4.0, **multi-document ACID transactions** are supported on replica sets,
  and since 4.2 on sharded clusters. These transactions use WiredTiger's MVCC and expose
  **snapshot isolation** semantics; the session API provides retryable writes and causal
  consistency.
- Durability/acknowledgement is governed by **write concern** (`w`, `j`, `wtimeout`) and
  read freshness by **read concern** (`local`, `majority`, `snapshot`, `linearizable`).
  These knobs are the explicit "consistency contract" surface — a pattern ReduntDB should
  mirror (overview §3.3).

## 6. Concurrency model

- **Document-level concurrency control** in WiredTiger: concurrent writes to *different*
  documents proceed in parallel, while conflicting writes to the *same* document are
  detected and one writer is retried/aborted (optimistic conflict detection on the document's
  update chain). There is no global write lock over all data.
- WiredTiger uses **MVCC update chains**: a document's on-disk record points to a chain of
  versions used for snapshots and conflict detection.
- The query layer uses **Hazard pointers** and lock-free epoch reclamation internally to
  keep reads from blocking writers.
- This maps well to ReduntDB's intent to avoid global locks and to use MVCC + optimistic
  concurrency control (ADR-005, ADR-008), though ReduntDB targets **shard-per-core**
  ownership rather than a shared WT cache.

## 7. Distribution and replication model

- **Replica sets** provide high availability. One node is **primary** (accepts writes),
  others are **secondaries** that replicate via the **oplog** (a capped collection of
  idempotent write records). A majority of voting members elect a new primary after
  failure; elections carry a term ("election / epoch") to fence stale leaders. Reads can
  be served by secondaries with read preference.
- **Sharding** provides horizontal scale:
  - `mongos` routers route client requests using the shard key.
  - A **config server replica set** stores cluster metadata (shard key ranges, chunk map).
  - Each **shard** is itself a replica set.
- **Shard key selection** determines distribution. Ranged shard keys give locality and
  range-scan targets but risk hotspots (monotonically increasing keys concentrate writes
  on the "last" chunk). **Hashed shard keys** spread writes evenly but sacrifice range
  queries. Shard keys are effectively immutable once chosen (historically), and a poor
  choice is expensive to correct — a lesson directly relevant to ReduntDB ADR-007.
- **Chunk balancing.** The key space is divided into **chunks** (default target size).
  Chunks split when they grow and the **balancer** migrates chunks between shards to
  equalize counts. A chunk that cannot be split (e.g. too many documents share a single
  shard-key value) becomes a **jumbo chunk** and blocks balancing.
- ReduntDB's **virtual partitions + partition map + ownership epochs** (ADR-007) are a
  deliberate improvement over MongoDB's direct key-range→shard mapping: routing is
  independent of node count and migration is fenced by epochs/tokens.

## 8. Consistency model

- Default reads are from the primary with **read concern `local`** (may see uncommitted-to-
  majority data). **`majority`** read concern returns data acknowledged by a majority;
  **`linearizable`** provides the strongest single-document guarantee.
- **Causal consistency** is available through client sessions (a cluster time / operation
  time is carried forward), enabling read-your-writes within a session.
- **Change streams** expose committed data changes as a resumable, ordered stream
  (built on the oplog plus an aggregation-pipeline interface with `$changeStream`, and
  resume tokens). Change streams are the closest MongoDB analog to the **change-event
  stream** ReduntDB's projection engine needs (overview §3.3, ADR-006): they are
  incremental, ordered per shard, and resume-able.
- **Aggregation pipelines** are the general execution model for read/transform work:
  a sequence of stages (`$match`, `$group`, `$sort`, `$lookup`, `$facet`, `$out`, `$merge`,
  `$changeStream`, …) that push work toward shards and merge results. `$lookup` implements
  left-outer joins at query time — the JOIN-heavy path ReduntDB deliberately avoids as a
  foundation.
- **Materialized views** are *not* first-class in MongoDB. They are emulated via
  aggregation with `$out` (full replace) or `$merge` (incremental merge into a collection),
  typically driven by an external scheduler. There is **no automatic, lineage-aware,
  incrementally maintained projection** — a gap ReduntDB's projection engine explicitly
  aims to fill (ADR-006). MongoDB's `$merge` does not track dependencies, lag metadata, or
  sync modes.

## 9. Known performance bottlenecks

- **Document growth & the 16 MB limit.** Large embedded arrays cause document moves and
  rule out unbounded embedding; MongoDB treats "unbounded arrays" as an anti-pattern.
- **Multi-key index explosion.** Indexing arrays creates one key per element, inflating
  index size and write cost.
- **Cache eviction / checkpoint stalls.** Under high write load, WiredTiger eviction and
  checkpoints can cause latency spikes ("WT cache pressure").
- **Monotonic shard keys** cause single-shard hotspots; **jumbo chunks** stall balancing.
- **Scatter-gather with `$lookup` / non-shard-key queries** broadcasts to all shards,
  multiplying tail latency.
- **Text / geospatial indexes** are heavier to maintain than plain B-trees.
- **TTL reaping** is a background best-effort process and is not precise.

## 10. Which concepts ReduntDB should ADOPT (and why)

- **Client-generated, no-allocator, time-sortable IDs.** ObjectId's design validates that
  IDs can be generated without central coordination; ReduntDB adopts the stronger
  **UUIDv7** (ADR-002) with the same "identity ≠ location" separation.
- **Indexes as independent B-tree structures** with compound prefix scans and partial
  filtering (ADR-004). MongoDB demonstrates that decoupling indexes from the record is
  practical and effective.
- **Document-level (fine-grained) optimistic concurrency** with MVCC update chains
  (ADR-005): avoid coarse locks; abort/retry on conflict.
- **Explicit consistency knobs.** Read concern / write concern is a good precedent for
  ReduntDB's "never silently stale" contract (overview §3.3): make freshness a named,
  inspectable choice.
- **Change streams as a resumable, ordered change feed.** ReduntDB's projection pipeline
  needs exactly this shape (commit log → change event → incremental update), including
  resume tokens for crash recovery.
- **Aggregation pipelines as a staged execution model** for filtering, aggregation, and
  sorting — useful for ReduntDB's query layer and query-backed projection fields (§5.3D),
  without treating `$lookup` as the foundation.
- **Replica-set oplog + leader-epoch fencing** as evidence that per-partition, log-based
  replication with term/epoch fencing works at scale (ADR-007 ownership epochs).

## 11. Which concepts ReduntDB should AVOID (and why)

- **Tree-shaped documents as the storage model.** ReduntDB is flat-first (ADR-003); BSON's
  per-document field names and nested-path traversal are the opposite of a compact typed
  flat record.
- **JSON/BSON as the mandatory physical encoding.** A bounded `JSON(n)` field type is fine
  (ADR-003), but not the representation of every record.
- **Client-visible joins via `$lookup` as a foundation.** ReduntDB prefers denormalized
  physical projections and query-backed fields over repeated runtime joins.
- **Ad-hoc materialized views (`$out`/`$merge`) with no lineage, dependency tracking, or
  lag reporting.** ReduntDB's projection engine must be first-class, incremental, and
  contract-bearing.
- **`hash(key) % node_count`-style or immutable shard-key routing.** ReduntDB uses a
  node-count-independent partition map with a fixed VP count (ADR-007).
- **Jumbo-chunk / immutable-shard-key failure modes.** Partitioning must tolerate hot
  tenants via bucketing (ADR-007).
- **Unbounded array embedding.** ReduntDB caps embedded collections and pushes large
  child sets behind query-backed fields (§5.3C/D).

## Implications for ReduntDB

- MongoDB validates three of ReduntDB's bedrock ideas — **independent indexes**, **client-
  side sortable IDs**, and **log-driven change feeds** — and provides a working existence
  proof for fine-grained optimistic MVCC concurrency. These reinforce **ADR-002, ADR-004,
  ADR-005, ADR-006**.
- MongoDB's principal gap is exactly where ReduntDB positions itself: **first-class,
  lineage-aware, incrementally maintained projections** (ADR-006). MongoDB's `$merge`-based
  "materialized views" are manual, untracked, and staleness-blind, so ReduntDB should treat
  the projection engine, not the document store, as its differentiator.
- MongoDB's **shard-key/chunk** model is a cautionary tale for **ADR-007**: routing must be
  decoupled from node count and hot ranges must be splittable, which the virtual-partition
  + epoch design is built to avoid.
- MongoDB's **read/write concern** surface is a concrete template for ReduntDB's
  "configurable consistency, never silent staleness" contract (overview §3.3).

## References

- MongoDB Manual (official documentation home): https://www.mongodb.com/docs/
- MongoDB Transactions (multi-document ACID): https://www.mongodb.com/docs/manual/core/transactions/
- MongoDB Read Concern / Write Concern: https://www.mongodb.com/docs/manual/reference/read-concern/ , https://www.mongodb.com/docs/manual/reference/write-concern/
- MongoDB Change Streams: https://www.mongodb.com/docs/manual/changeStreams/
- MongoDB Sharding and shard keys: https://www.mongodb.com/docs/manual/sharding/ , https://www.mongodb.com/docs/manual/core/sharding-shard-key/
- MongoDB `$merge` / on-demand materialized views: https://www.mongodb.com/docs/manual/reference/operator/aggregation/merge/
- MongoDB `ObjectId` reference: https://www.mongodb.com/docs/manual/reference/bson-types/#objectid
- BSON specification: https://bsonspec.org/
- WiredTiger storage engine documentation: https://source.wiredtiger.com/
- MongoDB Indexes (types and overview): https://www.mongodb.com/docs/manual/indexes/
- Query plans and the multi-planner (`explain`): https://www.mongodb.com/docs/manual/core/query-plans/
