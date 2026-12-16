# Cross-System Feature Analysis Matrix

> Phase 0 deliverable for ReduntDB. This document is the **piece-by-piece** cross-system
> analysis that proves every feature named in `PLAN.md` (§3 research systems, §4–§9 features,
> §13 questions) has been examined across the reference systems and given an explicit
> ReduntDB verdict. It is the index that ties the `docs/inspirations/*` deep-dives to the
> `docs/plans/architecture/*` specification and the `docs/plans/decisions/ADR-*` records.
>
> It must remain consistent with the canonical decisions in
> [`../plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be raised
> as a change request. No benchmark number or version is asserted here; structural
> statements and design positions only.

## Legend

**ReduntDB verdict** — what ReduntDB does with the mechanism:

| Verdict | Meaning |
|---------|---------|
| **Adopt** | Take the mechanism essentially as-is (possibly narrowed in scope). |
| **Adapt** | Take the underlying idea, but change it to fit the flat-first model / Phase-0 scope. |
| **Avoid** | Deliberately do **not** use this mechanism (and the reason is recorded). |
| **Defer** | Out of scope for Phase 0/1; recorded as a roadmap item, never silently dropped. |

**Evidence tag** — confidence in the claim:

| Tag | Meaning |
|-----|---------|
| `[Fact]` | Grounded in a research note, an ADR/architecture doc, or a named primary source. |
| `[Assumption]` | Believed but **not yet validated** by a Phase-0 experiment; to be resolved by a `PLAN.md` §11/§12 experiment. |

Cells without a tag are structural/definitional statements taken verbatim from the cited
ReduntDB docs. `[Fact]`/`[Assumption]` tags appear mainly in Part B and "Gaps" where a
judgement is being made.

---

## Systems covered

Every system below was studied for its *internal architecture* (not its feature marketing);
each line links to its research note (or, for the brief entries, to
[`storage-engine-comparison.md`](./storage-engine-comparison.md) §6).

| System | One-line relevance to ReduntDB | Note |
|--------|-------------------------------|------|
| MongoDB | Document model, BSON, WiredTiger B-tree, ObjectId, change streams, sharding chunks — closest packaged analog and a source of anti-patterns. | [mongodb.md](./mongodb.md) |
| PostgreSQL | Clean separation of heap/index/MVCC/planner; WAL+checkpoint, TOAST, JSONB, access methods — the decomposition template. | [postgresql.md](./postgresql.md) |
| YugabyteDB (YSQL) | DocDB tablets, per-tablet Raft, HLC, intent/status-table, control/data planes — strongest distributed reference for ADR-007. | [yugabytedb.md](./yugabytedb.md) |
| CockroachDB | Pebble ranges, per-range Raft, leaseholders, serializable-by-default — the cost of distributed consistency. | [cockroachdb.md](./cockroachdb.md) |
| Materialize | Differential dataflow, `(data,time,diff)`, arrangements, frontiers — the canonical reference for the projection engine. | [materialize.md](./materialize.md) |
| ScyllaDB | Shard-per-core, Seastar, per-shard LSM, token ring/tablets, LWT — the reference for multicore execution (ADR-008). | [scylladb.md](./scylladb.md) |
| FoundationDB | Unbundled transactions, ordered KV, tuple layer, OCC, strict serializability — the canonical order-preserving-key contract. | [foundationdb.md](./foundationdb.md) |
| TiKV | Multi-Raft regions, RocksDB (raftdb/kvdb), Percolator 2PC, PD/TSO, coprocessor pushdown. | [tikv.md](./tikv.md) |
| TiDB | Stateless SQL layer over stateful KV — confirms SQL-as-a-layer over an ordered KV core. | [tidb.md](./tidb.md) |
| RocksDB | Industry-standard embedded LSM substrate — the evaluated-but-not-chosen Phase-1 alternative (ADR-001). | [rocksdb.md](./rocksdb.md); [storage-engine-comparison.md](./storage-engine-comparison.md) |
| Apache Cassandra | Masterless ring, tunable consistency, per-column-family replication — informs configurable consistency; weak transactions avoided. | [cassandra.md](./cassandra.md) |
| Redis | In-memory-first, latency-first, rich data structures — informs fast indexed reads; not a durable substrate. | [redis.md](./redis.md) |
| SurrealDB | Record IDs + record links over a KV foundation — conceptually closest to flat records + identifiers. | [surrealdb.md](./surrealdb.md) |
| FerretDB | MongoDB-wire protocol layer over PostgreSQL — a lesson in protocol/abstraction layering, not storage. | [ferretdb.md](./ferretdb.md) |
| DuckDB | Embedded columnar vectorized OLAP — informs analytic/computed projection representation. | [duckdb.md](./duckdb.md) |
| SingleStore | Rowstore + columnstore in one engine (HTAP) — two physical representations of one logical dataset. | [singlestore.md](./singlestore.md) |
| Apache Pinot | Real-time OLAP over immutable columnar segments — informs aggregation serving; immutable segments conflict with source transactions. | [pinot.md](./pinot.md) |
| ClickHouse | Columnar MergeTree + vectorized execution — analytic-projection representation only, strictly OLAP. | [clickhouse.md](./clickhouse.md) |
| redb / Fjall / sled (substrates) | Candidate durable KV substrates evaluated behind the `StorageEngine` trait; redb chosen for Phase 1. | [storage-engine-comparison.md](./storage-engine-comparison.md) |
| Universal references | Raft, Dynamo/consistent hashing, MVCC/SI, differential dataflow, LSM-tree (see overview §6 References). | [../plans/architecture/reduntdb-overview.md](../plans/architecture/reduntdb-overview.md) §6 |

---

## Part A — Cross-cutting feature matrix

Columns are the reference *families*. "Other" aggregates the secondary systems (TiDB,
Cassandra, Redis, SurrealDB, FerretDB, DuckDB, SingleStore, Pinot, ClickHouse, and the
redb/Fjall/sled substrates). "ReduntDB verdict" states Adopt/Adapt/Avoid/Defer; "Notes" links
the deciding ReduntDB doc.

### A.1 Data model & encoding

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Top-level data unit | BSON document tree | heap tuple | SQL row → ordered KV | partition + clustering row | KV pair; row over KV | ordered KV pair | `(data,time,diff)` collection | columnar batch | **Adopt** flat self-contained record | [data-model.md](../plans/architecture/data-model.md) DM-1 |
| Schema flexibility / evolution | schema-flexible | fixed schema, DDL rewrites | versioned descriptors | CQL schema | SQL schema | none (KV) | SQL | typed/columnar | **Adapt** versioned + tombstoning evolution | DM-2 |
| Mandatory physical encoding | BSON (names in every doc) | tuple + TOAST | KV-encoded row | row cells | KV-encoded | opaque bytes + tuple layer | arrangement | columnar | **Avoid** JSON/BSON-as-encoding | [record-format.md](../plans/architecture/record-format.md) RF-1 |
| Large value handling | 16 MB limit (anti-pattern) | TOAST out-of-line | KV value | LSM value | KV value | KV value | retained state | columnar | **Adopt** out-of-line overflow | record-format §8 |
| JSON as a value | the model itself | JSONB (decomposed) | JSON/JSONB | none | JSON column | none (KV) | SQL | varies | **Adopt** bounded `JSON(n)` field | ADR-003 |
| Typed values + total order | BSON type order | columns + collations | typed | CQL types | typed over KV | tuple layer | SQL | typed | **Adopt** per-column total order | data-model §6.1 |
| Identifier field in record | `_id` (in-doc) | TID (physical) | PK (physical) | PK token | region key | key bytes | n/a | varies | **Adapt** header `record_id`, not a dup field | record-format §4.1 |

### A.2 Identifiers

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| ID generation | ObjectId (client) | sequence/OID | UUID / sequential | timeuuid/UUID | auto-inc int | none | none | Snowflake, ULID | **Adopt** UUIDv7 | ADR-002 |
| Central allocator | none (client) | yes (sequence) | no (optional) | no | PD/TSO for ts | no | no | Snowflake worker | **Adopt** no central allocator | ADR-002 |
| Time-sortability | ~seconds (ObjectId) | no | no | timeuuid ~ | no | no | no | Snowflake k-sorted | **Adopt** time-sortable UUIDv7 | ADR-002 |
| Identity vs location | `_id` but shard-key coupled | physical TID | PK load-bearing for locality | token = placement | region = key range | key range = shard | n/a | varies | **Avoid** coupling | ADR-007 §8.1 |
| Index footprint of ID | 12 B ObjectId | variable | 16 B UUID | 16 B | int | bytes | n/a | mixed | **Adopt** fixed 16-byte UUIDv7 | `[Assumption]` UUIDv7 vs ObjectId cost measured in Exp.1 |

### A.3 Physical storage

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Core structure | WiredTiger B-tree | 8 KB heap pages | Pebble LSM / RocksDB tablets | per-shard LSM | RocksDB LSM | COW B-tree ("ssd") | arrangements | LSM / columnar | **Adopt** pluggable trait; redb (B-tree) Phase 1 | ADR-001, [storage-engine.md](../plans/architecture/storage-engine.md) |
| Durability log | WT journal | WAL + checkpoint | Raft log + Pebble WAL | commitlog | raftdb WAL (2× RocksDB) | TLogs + WAL | persisted state | WAL/segments | **Adapt** ReduntDB WAL frames, layered | ADR-005 TXN-2 |
| MVCC placement | WT update chains | in-heap xmin/xmax + VACUUM | key‖timestamp suffix | cells + LWW | key‖timestamp | read-version pin | `(data,time,diff)` | varies | **Adopt** version chains tagged by `CommitTs` | ADR-005 TXN-1 |
| Delete representation | delete marker | dead tuple + VACUUM | MVCC tombstone | tombstones (pain) | MVCC tombstone | MVCC | retraction (−1) | varies | **Adopt** tombstones + GC horizon | ADR-005; Scylla caveat [scylladb.md](./scylladb.md) §9 |
| GC / compaction | WT eviction/split | VACUUM/autovacuum | LSM compaction | LSM compaction | RocksDB compaction | range split/rebalance | frontier | LSM | **Adapt** GC at snapshot horizon; substrate-swappable | storage-engine §6 |
| Substrate swap boundary | no | no | no | no | no | pluggable engine | storage/compute | no | **Adopt** `StorageEngine` trait | ADR-001 SE-1 |
| Key namespacing | collections/index WT tables | relfile/segment | key prefix | keyspace/table | region key prefix | key range | n/a | varies | **Adopt** 1-byte key-space prefixes | storage-engine §5.2 |

### A.4 Indexing

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Index independence | separate WT B-trees | separate structures (TIDs) | separate KV ranges | local / GSI | KV entries (layer) | KV entries (layer) | arrangements | varies | **Adopt** independent index structures | ADR-004, [indexing.md](../plans/architecture/indexing.md) |
| Access methods | compound, multikey, partial, TTL, wildcard, text, geo, hashed | B-tree, hash, GIN, GiST, SP-GiST, BRIN | B-tree, hash-sharded, inverted | primary token + local SI | KV range | tuple layer | arrangements | columnar/bitmap | **Adopt** modular `Index` trait (hash + ordered now) | IDX-2 |
| Composite / prefix | ESR compound | multicolumn left-prefix | index cols + PK | clustering cols | index cols + PK | tuple encoding | keyed arrangement | varies | **Adopt** composite prefix on `OrderedIndex` | IDX-3 |
| Covering | covered queries | index-only scans | STORING columns | — | — | — | — | — | **Adopt** covering index | IDX-3 |
| Canonical key encoding | per-index BSON | per-AM type | KV order-preserving | CQL | KV order-preserving | **tuple layer** | n/a | varies | **Adopt** one order-preserving `IndexKey` | IDX-1 |
| Maintenance timing | commit-time | update = new version + all indexes | transactional KV batch | local per-shard | transactional KV entries | transactional (layer) | delta arrangement | varies | **Adopt** commit-time transactional | IDX-4 |
| Online creation | background builds | `CREATE INDEX CONCURRENTLY` | online schema change | limited | online add index | n/a | n/a | varies | **Adopt** online build state machine | IDX-5 |
| Index recovery | WAL | WAL replay | Raft/Pebble | — | raftdb | — | reconstitution | varies | **Adopt** WAL replay + rebuild tool | IDX-6 |
| Planner | multi-planner + cost | cost-based | cost-based DistSQL | query-first (no general planner) | coprocessor | — | dataflow | varies | **Adapt** heuristic + stats, plan cache | IDX-8, QE-4 |
| Specialized types (text/geo/inverted/bitmap/learned) | yes | GIN/GiST/BRIN | inverted | SASI/etc | — | — | — | columnar/bitmap | **Defer** | IDX-7 |
| Bloom filters | — | — | LSM bloom | LSM bloom | RocksDB bloom | — | — | LSM | **Defer** (measure first) | IDX-7 |

### A.5 Transactions

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Default isolation | snapshot (4.0+) | read committed | **serializable** | tunable / LWW | snapshot isolation | strict serializable | strict serializable | varies | **Adopt** snapshot isolation (Phase 0) | ADR-005 |
| Concurrency control | doc-level optimistic | MVCC + heavy locks + SSI | MVCC + timestamp cache | LWW | OCC / pessimistic | OCC + resolvers | timestamp oracle | varies | **Adopt** OCC + snapshot | TXN-1, TXN-3 |
| Cross-node transactions | multi-doc ACID | none (single-writer) | 2PC | limited | Percolator 2PC | unbundled global | n/a | 2PC | **Defer** distributed txn; local fast path | TXN-4 |
| Commit coordination | primary + oplog | WAL fsync | Raft per range + 2PC | Paxos LWT | Raft per region + 2PC | resolvers/proxies | timestamp oracle | varies | **Avoid** global coordinator on write path | TXN-6 |
| Write buffering | WT txn | none (in-place) | intents | — | intents + locks | local buffer + conflict ranges | n/a | varies | **Adopt** intents + OCC validate | TXN-3 |
| Conflict handling | abort/retry | lock wait + deadlock detect | retryable errors | LWW | abort/retry | abort/retry | n/a | varies | **Adopt** abort-and-retry (documented) | TXN-3 |
| Recovery | journal replay | WAL from checkpoint | Raft + WAL | commitlog replay | Raft log replay | log replay | reconstitution | varies | **Adopt** WAL replay + torn-tail truncate | [recovery.md](../plans/architecture/recovery.md) |
| Guarantee honesty | read/write concern | isolation levels | strong claims | tunable | limited | documented limits | documented | varies | **Adopt** guarantee ledger | TXN-7 |

### A.6 Concurrency & execution

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Execution unit | shared WT threads | process-per-connection | DistSQL (distributed) | **shard-per-core** | many Raft groups/threads | specialized roles | dataflow workers | varies | **Adopt** shard-per-core, shared-nothing | ADR-008 |
| Cross-core comms | shared cache | shared buffers/locks | network | message passing, bounded | Raft/threads | network | progress tracking | varies | **Adopt** bounded queues | ADR-008 |
| Async policy | internal | n/a (processes) | async coordination | cooperative event loop | async I/O | async | dataflow | varies | **Adapt** async only at the boundary | ADR-008 |
| Core pinning / NUMA | no | no | no | **yes** | partial | no | no | varies | **Adopt** CPU pinning + NUMA-aware | ADR-008, [scylladb.md](./scylladb.md) §6 |
| Memory ownership | shared alloc | shared buffers | shared | per-shard arenas | shared | shared | workers | varies | **Adopt** per-shard ownership | ADR-008 |
| Query model | aggregation pipeline (`$lookup` join) | planner+executor joins | DistSQL | query-first | coprocessor pushdown | layer | dataflow | columnar vectorized | **Adapt** flat pipeline, no join-first | QE-1 |
| Pushdown | predicate | predicate pushdown | DistSQL pushdown | — | coprocessor | — | delta | varies | **Adopt** predicate pushdown to index | QE-3 |
| Backpressure | — | — | — | bounded queues | — | — | frontier backpressure | varies | **Adopt** backpressure | ADR-008 |

### A.7 Distribution & partitioning

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Partition unit | chunk (shard-key range) | declarative partition | range / tablet | token / vnode / tablet | region | key range | compute cluster | varies | **Adopt** fixed virtual partitions (~4096) | ADR-007, [partitioning.md](../plans/architecture/partitioning.md) |
| Routing | shard key + config servers | n/a (single) | range → leaseholder | token → replica | region → leader | key range → team | cluster | varies | **Avoid** `hash % N`; **Adopt** stable hash + map | DR-007.7 |
| Placement algorithm | balancer | n/a | allocator | consistent hashing | PD scheduler | distribution role | — | varies | **Adopt** rendezvous/HRW + explicit map | DR-007.7 |
| Rebalancing | chunk migration | n/a | range move, snapshot+catchup | stream ranges | region move | range move | n/a | varies | **Adopt** snapshot + catch-up + epoch | [distributed-architecture.md](../plans/architecture/distributed-architecture.md) |
| Split / merge | chunk split, jumbo chunk | partition attach | range split/merge | tablet | region split/merge | range split | n/a | varies | **Adapt** manual VP split Phase 0; auto deferred | partitioning §6.4 |
| Fencing | election term | n/a | lease | — | Raft term | coordinators | n/a | varies | **Adopt** ownership epochs / fencing tokens | partitioning §5.2 |
| Colocation | no (shard key) | partition-wise join | interleaved tables | clustering | — | — | — | varies | **Adopt** colocation by shared key | partitioning §6.1 |
| Hot tenant / large key | monotonic hotspot, jumbo chunk | — | hash-sharded index | hot partition | hot region | hot key (OCC) | join blow-up | varies | **Adopt** bucketing | DR-007.8, DR-007.9 |
| Control vs data plane | config servers | n/a | — | — | PD | coordinators | storage/compute | varies | **Adopt** separate planes | ADR-007 §3.5 |

### A.8 Replication & consistency

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Replication unit | replica set / oplog | streaming standby | Raft per range | ring, RF | Raft per region | TLogs | storage/compute | varies | **Adopt** per-partition Raft RF=3 | ADR-007, [replication.md](../plans/architecture/replication.md) |
| Global consensus | no | no | no | no | no | small config group | no | varies | **Avoid** a single global group | ADR-007 |
| Write path | primary + write concern | primary WAL | leader + quorum | coordinator + tunable | leader + quorum | proxies/TLogs | n/a | varies | **Adopt** leader + quorum | replication §3 |
| Local reads | primary read pref | replica read | **leaseholder read** | tunable | lease read | read version | timestamp read | varies | **Adopt** leaseholder local reads | replication §4 |
| Follower reads | secondary + read concern | hot standby | follower read (closed ts) | — | stale read | — | `AS OF` | varies | **Adopt** bounded-stale follower reads | replication §4 |
| Consistency default | causal/local | strong (single-node) | serializable | eventual/quorum | SI / linearizable | strict serializable | strict serializable | varies | **Adopt** strong source + tunable derived | ADR-006 |
| Staleness reporting | read concern | — | follower-read staleness | tunable CL | — | — | frontier / `AS OF` | varies | **Adopt** explicit lag metadata | ADR-006 |
| Snapshot transfer | initial sync | base backup | snapshot + catchup | streaming | snapshot | recovery replay | reconstitution | varies | **Adopt** Raft `InstallSnapshot` | replication §5 |
| Failure detection | heartbeat/election | — | Raft heartbeat | gossip | Raft heartbeat | coordinators | — | varies | **Adopt** Raft heartbeat (authority stays in group) | replication §6 |

### A.9 Projections / materialized views / CDC

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| First-class derived object | no (`$merge` emulation) | no (matview) | no | MV (partial) | no | Record Layer | **yes** | varies | **Adopt** first-class projection | ADR-006, DR-006.1 |
| Maintenance model | manual `$out`/`$merge` | `REFRESH` (full) | — | MV | — | layer | **differential dataflow** | refresh/stream | **Adopt** delta-based incremental | DR-006.2 |
| Dependency / lineage | none | none | — | — | — | record layer | dataflow graph | varies | **Adopt** column lineage catalog | [projection-engine.md](../plans/architecture/projection-engine.md) §2 |
| Change feed | change streams (resumable) | logical decoding | changefeed | — | TiCDC | — | source ingest | varies | **Adopt** resumable change feed | ADR-006 |
| Incremental aggregates | recompute | `REFRESH` | — | — | — | — | `reduce` | streaming agg | **Adopt** decomposable aggregates only | projection-engine §3B |
| Sync modes | — | — | — | — | — | — | always-on | varies | **Adopt** ATOMIC / ASYNC / DEFERRED | DR-006.3 |
| On-demand large children | `$lookup` (join) | join | — | — | — | — | arrangements (blow-up) | — | **Adopt** on-demand query-backed field | QE-2, DR-006.4 |
| Lag / freshness reporting | none | none | — | — | — | — | frontier | varies | **Adopt** mandatory lag metadata | projection-engine §5.3 |
| Rebuild strategy | drop/recreate | `REFRESH`/`REINDEX` | — | — | — | — | reschedule | varies | **Adopt** blue/green rebuild | projection-engine §9 |

### A.10 Operations

| Feature/Mechanism | MongoDB | PostgreSQL | YSQL/Cockroach | ScyllaDB/Cassandra | TiKV/TiDB | FoundationDB | Materialize | Other | ReduntDB verdict | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| Operational complexity | medium | medium | high | high | high | high | high | varies | **Adopt** low complexity (redb) | ADR-001 |
| Build / toolchain | C++ (WT) | C | Go + C++ | C++ | Rust + C++ | C++ | Rust | varies | **Adopt** pure-Rust-first | ADR-001 |
| Config surface | many knobs | many | many | many | many | many | many | many | **Adapt** minimal knobs | storage-engine-comparison §5 |
| Deployability | monolithic | process-per-conn | multi-service | multi-node | TiKV+PD+TiDB | multi-role | storage+compute | varies | **Avoid** microservices; keep monolith | ADR-008, [rust-architecture.md](../plans/architecture/rust-architecture.md) |
| Observability | metrics/`explain` | `EXPLAIN`, `pg_stat` | dashboards | — | — | — | — | varies | **Adopt** metrics + health + lag inspection | [phase-1-roadmap.md](../plans/architecture/phase-1-roadmap.md) WS10 |

---

## Part B — Feature-by-feature deep analysis

### B.1 Data model & record encoding — **Adopt** flat record, **Avoid** JSON-as-encoding

Every reference system separates *logical* model from *physical* representation, but few make
the record self-contained **and** flat. MongoDB's BSON embeds field **names** in every document
and models nested trees ([mongodb.md](./mongodb.md) §2); PostgreSQL stores tuples addressed by
physical `TID` ([postgresql.md](./postgresql.md) §2); CockroachDB/TiKV/YugabyteDB encode a row
as KV entries keyed by a load-bearing primary key ([cockroachdb.md](./cockroachdb.md) §2,
[tikv.md](./tikv.md) §2). ReduntDB keeps the record self-contained (`DM-1`: records are
independent values with a permanent identity) but encodes it as a compact typed binary layout
with column IDs instead of names, sorted fields, varint/zigzag integers, and a trailing CRC32
(`RF-1`, [record-format.md](../plans/architecture/record-format.md)). JSON survives only as a
**bounded field type** `JSON(n)`, mirroring PostgreSQL's treatment of JSONB as a decomposed
*vale* rather than the record container ([postgresql.md](./postgresql.md) §2). Large values go
out-of-line à la TOAST (record-format §8), avoiding MongoDB's unbounded-array/16 MB failure
mode. **Trade-off:** schema-dependent decode requires a catalog, and the byte layout is
provisional until validated by Experiment 1.

### B.2 Identifiers — **Adopt** UUIDv7 (no central allocator)

ObjectId proves client-side, no-allocator, ~time-sortable IDs work ([mongodb.md](./mongodb.md)
§2), but its 12-byte layout is BSON-specific and only second-granularity sortable. Snowflake
proves k-sorted integer IDs but needs a per-worker allocator and is not portable across
migration ([storage-engine-comparison.md](./storage-engine-comparison.md) §6). ReduntDB adopts
**UUIDv7** (ADR-002): 128-bit, globally unique without coordination, time-sortable, fixed
16-byte width placed at a known offset in the record header ([record-format.md](../plans/architecture/record-format.md)
§4.1), and — crucially — **decoupled from partition/location** so a record keeps its ID when
it moves (ADR-007 §8.1). The known hazard is that UUIDv7's time-sortability creates the same
monotonic-write hotspot CockroachDB mitigates with hash-sharded indexes
([cockroachdb.md](./cockroachdb.md) §10–11); ReduntDB answers it with bucketing (DR-007.8).
`[Assumption]` UUIDv7's storage/index cost vs ObjectId is to be measured (Exp.1).

### B.3 Physical storage & substrate — **Adopt** pluggable trait, redb for Phase 1

FoundationDB and TiKV show that a minimal ordered-KV + ACID-txn core can support every
higher-level abstraction ([foundationdb.md](./foundationdb.md) §2, [tikv.md](./tikv.md) §2).
ReduntDB mirrors this with a `StorageEngine`/`Store` trait (ADR-001, `SE-1`) over which the
record, index, transaction, and projection layers are built. Phase 1 selects **redb** — pure
Rust, ACID, MVCC snapshots, low operational complexity, no compaction daemon
([storage-engine-comparison.md](./storage-engine-comparison.md) §5). LSM engines (RocksDB,
Fjall, custom) are retained as evaluated alternatives because ReduntDB's *versioned* writes
are append-like and may suit an LSM; the trait is the swap and maintenance-risk boundary. MVCC
versions are stored **in the key** under `(table_id, record_id)` with a descending
`CommitTs` (storage-engine §5.3, `SE-2`), echoing TiKV's `key‖timestamp` and CockroachDB's
timestamp-suffixed keys ([tikv.md](./tikv.md) §2). **Trade-off:** a COW B-tree write path is
less write-optimized than an LSM; this is explicitly a measured risk (storage-engine §8.2).

### B.4 Indexing — **Adopt** independent, commit-time-maintained modular indexes

MongoDB (separate B-trees, compound prefix, the ESR rule), PostgreSQL (pluggable access
methods, covering/index-only scans, partial/expression indexes), CockroachDB/TiKV/FoundationDB
(indexes as independent transactional KV entries) all converge on the same lesson: **indexes
are separate structures maintained atomically with the data**
([mongodb.md](./mongodb.md) §4, [postgresql.md](./postgresql.md) §4,
[foundationdb.md](./foundationdb.md) §4). ReduntDB adopts this (ADR-004): a modular `Index`
trait (`IDX-2`) over one **canonical, order-preserving `IndexKey`** (`IDX-1`, the FoundationDB
tuple-layer idea) so hash-equality and ordered-comparison agree by construction. Phase 0 kinds:
primary-ID, `HashIndex`, `OrderedIndex`, composite and covering as ordered extensions
(`IDX-3`); partial indexes as a stretch. Maintenance is commit-time transactional (`IDX-4`),
recovering via WAL replay (`IDX-6`) with online build (`IDX-5`). Specialized types
(full-text/geo/inverted/bitmap/learned/bloom) are **deferred** (`IDX-7`), matching `PLAN.md`
§14. **Trade-off:** commit-time maintenance multiplies write amplification with index count —
a measured quantity, not an assumption (`IDX-4`, storage-engine §6.3).

### B.5 Transactions — **Adopt** MVCC + WAL + OCC → snapshot isolation; **Defer** distributed txn

FoundationDB (OCC read-version validation, `[foundationdb.md](./foundationdb.md)` §5–6) and
TiKV (timestamp-tagged MVCC snapshots) validate ReduntDB's model (ADR-005): MVCC snapshot
version chains tagged by `CommitTs` (`TXN-1`), a length-prefixed CRC-protected WAL with
torn-tail recovery (`TXN-2`, cf. PostgreSQL's WAL/redo, [postgresql.md](./postgresql.md) §3),
and optimistic read-set validation at commit with documented abort/retry (`TXN-3`). ReduntDB
**avoids** CockroachDB's serializable-by-default and global 2PC, and TiKV's PD/TSO in the
write path: the price is retry storms and round-trip amplification
([cockroachdb.md](./cockroachdb.md) §9–11, [tikv.md](./tikv.md) §11). Transaction scopes 1–3
(single record, one partition, same-node multi-partition) are Phase 0; scopes 4–5 (multi-node,
cross-shard) are **deferred** (`TXN-4`), justified by the colocation-vs-cross-partition cost
gradient YugabyteDB exposes ([yugabytedb.md](./yugabytedb.md) §5). `TXN-6` keeps the ordinary
write path local with no global coordination; `TXN-7` enforces an explicit guarantee ledger so
no ACID claim exceeds what is implemented.

### B.6 Concurrency & execution — **Adopt** shard-per-core shared-nothing (ScyllaDB)

ScyllaDB is the template (ADR-008): one shard per core owning its partitions, caches, and
indexes; CPU pinning; per-shard memory ownership; synchronous local execution; async only for
network/IO/cross-shard; bounded queues giving backpressure ([scylladb.md](./scylladb.md) §6).
ReduntDB **avoids** PostgreSQL's process-per-connection and shared buffer pool
([postgresql.md](./postgresql.md) §6), FDB's many specialized processes (operational cost,
[foundationdb.md](./foundationdb.md) §11), and any microservice/network split of compute and
storage (ADR-008, `PLAN.md` §14). The cooperative-scheduling hazard — a long task starves its
core — is explicitly mitigated by bounding per-shard work and offloading heavy background jobs
([scylladb.md](./scylladb.md) §11; [phase-1-roadmap.md](../plans/architecture/phase-1-roadmap.md) §5).

### B.7 Query execution & query-backed fields — **Adapt** flat pipeline, no join-first

ReduntDB rejects the join-centric executor ([postgresql.md](./postgresql.md) §6). The Phase 0
model (`QE-1`) is a flat pipeline: index seek/scan → filter → projection pruning → sort →
limit, with sort elided when the sort key is an index prefix. Predicate pushdown into index
prefixes/ranges (`QE-3`) follows PostgreSQL and TiKV's coprocessor pushdown
([tikv.md](./tikv.md) §7). Large child collections are **never embedded**: the `QUERY MIMIC`
field (`QE-2`, `DR-006.4`) stores a **compiled query definition** resolved on demand with
filters, sort, index selection, **keyset pagination**, limits, timeouts, and snapshot
awareness — ReduntDB's deliberate answer to Materialize's incremental-join blow-up risk
([materialize.md](./materialize.md) §9/§11) and to MongoDB's `$lookup`/16 MB anti-patterns
([mongodb.md](./mongodb.md) §9). Planner is heuristic-first with a plan cache (`QE-4`),
converging toward costing (`IDX-8`). Execution is shard-local (`QE-5`); cross-shard execution
is deferred.

### B.8 Distribution & partitioning — **Adopt** fixed virtual partitions + HRW + epochs

YugabyteDB validates tablet-style partitioning as the unit of replication/placement/movement
with a control/data-plane split ([yugabytedb.md](./yugabytedb.md) §7); ScyllaDB's token ring is
the ancestor but is node-count coupled ([scylladb.md](./scylladb.md) §7). ReduntDB (ADR-007)
uses a **fixed virtual-partition count** (candidate 4096, `DR-007.6`) independent of node
count, a **rendezvous/HRW** placement function with an authoritative epoch-stamped explicit
map (`DR-007.7`), `hash % node_count` explicitly **disallowed**, and **ownership
epochs/fencing tokens** (`partitioning.md` §5.2) — the same split-brain guard Raft terms and
MongoDB election epochs provide ([mongodb.md](./mongodb.md) §7). Colocation of related records
(`orders`/`order_items`/`order_flat`) mirrors YugabyteDB interleaving *and* CockroachDB's
own warning that colocation enables local transactions but can create hotspots
([cockroachdb.md](./cockroachdb.md) §9); bucketing (`DR-007.8`) bounds oversized keys/tenants,
and tenant partitioning is **not** forced (`DR-007.9`).

### B.9 Replication & consistency — **Adopt** per-partition Raft RF=3; **Avoid** global consensus & LWW

CockroachDB (per-range Raft + leaseholders), TiKV (multi-Raft regions + PD), and YugabyteDB
(per-tablet Raft + masters/tservers) all confirm the shape: consensus sharded with the data,
no single global group, leader-based quorum writes, and leaseholder reads
([cockroachdb.md](./cockroachdb.md) §7, [tikv.md](./tikv.md) §7, [yugabytedb.md](./yugabytedb.md) §7).
ReduntDB adopts per-partition Raft at RF=3 (ADR-007; [replication.md](../plans/architecture/replication.md)
§3–§4), with explicit bounded-stale **follower reads** that report their staleness — mirroring
CockroachDB's closed-timestamp follower reads and Materialize's frontier/`AS OF`
([cockroachdb.md](./cockroachdb.md) §8, [materialize.md](./materialize.md) §8). It **avoids**
ScyllaDB/Cassandra leaderless last-write-wins replication (no snapshot isolation; clock-skew
update loss, [scylladb.md](./scylladb.md) §11) and any custom Raft (prefer OpenRaft /
`etcd-io/raft`, `PLAN.md` §11 Exp.8). Replication does **not** upgrade single-node snapshot
isolation to global snapshot isolation (replication §11).

### B.10 Projections / incremental view maintenance — **Adopt** Materialize ideas, bounded

This is ReduntDB's differentiator. MongoDB has **no** first-class, lineage-aware, incrementally
maintained projection — `$merge` is manual, untracked, and staleness-blind
([mongodb.md](./mongodb.md) §8). Materialize's differential dataflow (`(data,time,diff)`
triples, arrangements, frontiers) is the canonical mechanism ([materialize.md](./materialize.md)
§2–§3). ReduntDB adopts the **ideas** but not the runtime: `DR-006.1` first-class persistent
projections; `DR-006.2` delta-based incremental maintenance with a **column-lineage** dependency
graph (`projection-engine.md` §2, the declarative equivalent of Materialize's operator graph);
`DR-006.3` three sync modes ATOMIC/ASYNC/DEFERRED with documented guarantees; `DR-006.4`
on-demand query-backed fields. It **avoids** embedding the Timely/Differential runtime,
keeping all state in memory, always-on reactive maintenance, and unguarded many-to-many
incremental joins ([materialize.md](./materialize.md) §11). It **adapts** MongoDB's
`read/write concern` and Materialize's frontier into mandatory, inspectable **lag metadata** and
named read-consistency modes (`TXN-5`, projection-engine §5.3) so the database never silently
claims freshness.

### B.11 Recovery — **Adopt** WAL replay + torn-tail handling

PostgreSQL's WAL + checkpoint + redo-point + torn-page model ([postgresql.md](./postgresql.md)
§3) and FoundationDB's recover-by-log-replay inform ReduntDB's layered recovery
([recovery.md](../plans/architecture/recovery.md)): authoritative records/versions recovered from the
ReduntDB WAL (length-prefix + CRC detects a torn tail, which is truncated, `TXN-2`); indexes
recovered by WAL replay or rebuilt; projections recovered by resumption from the last applied
source commit (Materialize's "recover by reconstitution", [materialize.md](./materialize.md)
§7). The open question of how much logical WAL to delegate to redb's own durability is
explicitly unresolved (recovery §3, storage-engine §8.2).

### B.12 Operations — **Adopt** low complexity, pure-Rust-first, modular monolith

FoundationDB's many specialized roles and CockroachDB/TiKV/YugabyteDB multi-service
deployments are powerful but operationally heavy ([foundationdb.md](./foundationdb.md) §11,
[cockroachdb.md](./cockroachdb.md) §9). ReduntDB optimizes for **low operational complexity**:
redb's single file and no-compaction-daemon ([storage-engine-comparison.md](./storage-engine-comparison.md)
§5), a pure-Rust build with no C++ toolchain (ADR-001), and a **modular monolith** with no
microservices and no mandatory network hop between query and storage (ADR-008,
[rust-architecture.md](../plans/architecture/rust-architecture.md) §1). Observability (metrics,
health, projection-lag and placement inspection, backup/restore) is planned as WS10
([phase-1-roadmap.md](../plans/architecture/phase-1-roadmap.md)).

---

## Part C — ReduntDB feature inventory & status

Every ReduntDB feature, its source inspiration, the deciding record, and its phase status.
Phase status derives from [phase-1-roadmap.md](../plans/architecture/phase-1-roadmap.md) (WS1–WS10,
M1–M10) and the ADRs.

| ReduntDB feature | Source inspiration | Decision | Phase status |
|---|---|---|---|
| Flat self-contained record model | MongoDB docs, SurrealDB records | DM-1, ADR-003 | Final (Phase 1) |
| UUIDv7 identifiers (no allocator, time-sortable) | MongoDB ObjectId, Snowflake, ULID | ADR-002 | Final (Phase 1) |
| Compact binary record format + CRC32 | Protobuf varint/zigzag (BSON rejected) | RF-1, ADR-003 | Phase 0 (provisional) |
| Bounded `JSON(n)` field type | PostgreSQL JSONB | ADR-003 | Phase 0 |
| Out-of-line large-value overflow | PostgreSQL TOAST | record-format §8 | Phase 0 |
| Versioned, tombstoning schema evolution | (synthesis) | DM-2 | Phase 1 |
| `StorageEngine` trait + redb substrate | FoundationDB/TiKV layer model; substrate comparison | ADR-001, SE-1 | Phase 1 (WS1) |
| Key-space prefixes + in-key MVCC version chains | TiKV `key‖ts`, CockroachDB | SE-2 | Phase 1 (WS1) |
| Modular `Index` trait | PostgreSQL access methods | ADR-004, IDX-2 | Phase 1 (WS3) |
| Canonical order-preserving `IndexKey` | FoundationDB tuple layer | IDX-1 | Phase 0 (Exp.2) |
| `HashIndex` (equality) | PostgreSQL hash, Mongo hashed | IDX-2 | Phase 1 (WS3) |
| `OrderedIndex` (range/prefix) | PostgreSQL B-tree | IDX-2 | Phase 1 (WS3) |
| Composite + covering index | MongoDB ESR, PostgreSQL covering | IDX-3 | Phase 1 (WS3) |
| Partial / filtered index | MongoDB, PostgreSQL | IDX-7 | Phase 0 (stretch) |
| Commit-time transactional index maintenance | FoundationDB/TiKV/CockroachDB | IDX-4 | Phase 1 (WS3) |
| Online index build | PostgreSQL `CONCURRENTLY` | IDX-5 | Phase 1 (WS3) |
| Index recovery via WAL replay | PostgreSQL | IDX-6 | Phase 1 (WS3) |
| Heuristic planner + stats + plan cache | MongoDB multi-planner, PostgreSQL | IDX-8, QE-4 | Phase 1 (WS4) |
| MVCC snapshot version chains (`CommitTs`) | FoundationDB, TiKV | TXN-1, ADR-005 | Phase 1 (WS2) |
| WAL with CRC frames + torn-tail recovery | PostgreSQL WAL/redo | TXN-2 | Phase 1 (WS2) |
| Optimistic concurrency (abort/retry) | FoundationDB | TXN-3 | Phase 1 (WS2) |
| Local transaction scopes 1–3 | TiKV/YugabyteDB cost gradient | TXN-4 | Phase 0/1 |
| Snapshot isolation | FoundationDB, TiKV | ADR-005 | Phase 1 (WS2) |
| Projection consistency modes / read-your-writes | MongoDB read/write concern, Materialize `AS OF` | TXN-5 | Phase 1 (WS5) |
| Guarantee-documentation ledger | `PLAN.md` §11 Exp.3 | TXN-7 | Final (rule) |
| Shard-per-core, shared-nothing execution | ScyllaDB | ADR-008 | Phase 1 (WS6) |
| CPU pinning + NUMA-aware placement | ScyllaDB | ADR-008 | Phase 1 (WS6) |
| Bounded cross-shard queues + backpressure | ScyllaDB, Materialize | ADR-008 | Phase 1 (WS6) |
| Sync local + async-at-boundary execution | ScyllaDB | ADR-008 | Phase 1 (WS6) |
| Flat query pipeline (no join-first) | (synthesis) | QE-1 | Phase 1 (WS4) |
| Query-backed fields (`QUERY MIMIC`) | Materialize blow-up avoidance | QE-2, DR-006.4 | Phase 0 (Exp.5) |
| Predicate pushdown to index | PostgreSQL, TiKV coprocessor | QE-3 | Phase 1 (WS4) |
| Keyset pagination | (standard technique) | QE-2 | Phase 1 (WS4) |
| Streaming aggregation (bounded) | (synthesis) | QE-3 | Phase 1 (WS4) |
| Shard-local query execution | ScyllaDB | QE-5 | Phase 1 (WS4) |
| Fixed virtual partitions (~4096) | YugabyteDB tablet, ScyllaDB vnode/tablet | ADR-007, DR-007.6 | Phase 0 (Exp.7) |
| Rendezvous/HRW placement + explicit epoch map | Dynamo consistent hashing (improved) | DR-007.7 | Phase 0 (Exp.7) |
| Ownership epochs / fencing tokens | Raft terms, MongoDB election epoch | ADR-007 | Phase 0/1 |
| Colocation of related records | YugabyteDB interleaved tables | partitioning §6.1 | Phase 1 (WS7) |
| Bucketing for large keys/tenants | CockroachDB hash-sharding | DR-007.8, DR-007.9 | Phase 1 (WS7) |
| Per-partition Raft groups (RF=3) | CockroachDB, TiKV, YugabyteDB | ADR-007 | Phase 1 (WS8) |
| Leader-based quorum writes | Raft | replication §3 | Phase 1 (WS8) |
| Leaseholder local reads | CockroachDB, TiKV | replication §4 | Phase 1 (WS8) |
| Bounded-stale follower reads | CockroachDB | replication §4 | Phase 1 (WS8) |
| Snapshot transfer + log compaction | Raft | replication §5 | Phase 1 (WS8) |
| Topology-aware replica placement | CockroachDB/YugabyteDB | replication §9 | Phase 1 (WS9) |
| Control-plane / data-plane separation | YugabyteDB, FoundationDB | ADR-007 §3.5 | Phase 1 (WS9) |
| First-class physical projections | Materialize | DR-006.1 | Phase 1 (WS5) |
| Column-lineage dependency catalog | Materialize dataflow graph | DR-006.2 | Phase 1 (WS5) |
| Incremental delta maintenance | Materialize differential dataflow | DR-006.2 | Phase 1 (WS5) |
| Incremental computed aggregates | Materialize `reduce` | projection-engine §3B | Phase 1 (WS5) |
| Sync modes ATOMIC / ASYNC / DEFERRED | (synthesis) | DR-006.3 | Phase 1 (WS5) |
| Mandatory lag metadata | Materialize frontier, MongoDB read concern | projection-engine §5.3 | Phase 1 (WS5) |
| Commit-log / change-event feed | MongoDB change streams, PostgreSQL logical decoding | ADR-006 | Phase 1 (WS5) |
| Blue/green projection rebuild | (synthesis) | projection-engine §9 | Phase 1 (WS5) |
| Projection colocation by anchor key | (synthesis) | projection-engine §11 | Phase 1 (WS5) |
| WAL replay + idempotent recovery | PostgreSQL/ARIES | recovery.md | Phase 1 (WS2) |
| Modular monolith workspace (8 crates) | (synthesis) | ADR-008, rust-architecture | Phase 1 (WS1–WS10) |
| Metrics / health / lag inspection tooling | (synthesis) | phase-1-roadmap WS10 | Phase 1 (WS10) |
| **Distributed transactions (2PC)** | YugabyteDB, CockroachDB, TiKV | TXN-4 | **Deferred** (post-Phase 1) |
| **Serializable isolation** | CockroachDB, FoundationDB | ADR-005 | **Deferred** |
| **Complete SQL engine / JOINs** | PostgreSQL | QE-6 | **Deferred** |
| **Full-text / geospatial / inverted / bitmap / learned indexes** | PostgreSQL, MongoDB | IDX-7 | **Roadmap** |
| **Cross-shard query execution** | CockroachDB DistSQL | QE-5, QE-6 | **Deferred** |
| **Automatic hotspot split** | CockroachDB, MongoDB balancer | DR-007.6 | **Deferred** (`PLAN.md` §13 Q32) |
| **Custom LSM / custom Raft** | — | ADR-001, ADR-007 | **Avoid** (forbidden unless measured) |
| **Microservices / network compute-storage split** | TiKV/TiDB | ADR-008 | **Avoid** |
| **Magical JSON-as-encoding / unbounded embedding** | MongoDB | ADR-003, `PLAN.md` §14 | **Avoid** |

---

## Part D — PLAN.md §13 question traceability

`PLAN.md` §13 requires Phase 0 to **resolve or explicitly defer** 37 research questions
(storage, transactions, projections, indexing, distribution, execution). Every question is
mapped below to the record that resolves it or the deferral that carries it, so nothing in
the specification is silently unanswered. "Resolution" is the deciding doc; "Status" is
`Resolved` (decided, possibly provisional), `Provisional` (decided but experiment-gated), or
`Deferred` (out of Phase 0/1 scope, tracked).

**Storage**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 1 | RocksDB vs redb vs Fjall vs custom? | ADR-001 — redb for Phase 1 behind `StorageEngine` trait | Provisional |
| 2 | LSM-first or B-tree-first? | ADR-001, storage-engine §8.2 — B-tree (redb) now; LSM retained as measured alternative | Provisional |
| 3 | Binary record encoding? | ADR-003, `RF-1` — compact typed binary + CRC32 | Provisional |
| 4 | Schema evolution? | data-model `DM-2` — versioned + tombstoning, full tooling later | Resolved (Phase 1) |
| 5 | Large values? | record-format §8 — out-of-line overflow (TOAST-like) | Resolved |

**Transactions**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 6 | Default transaction scope? | `TXN-4`, ADR-005 — scopes 1–3 (record / partition / same-node) | Resolved |
| 7 | Practical isolation guarantees? | ADR-005 — snapshot isolation; serializable deferred | Resolved |
| 8 | Distributed transactions initially? | `TXN-4` — deferred (post-Phase 1) | Deferred |
| 9 | Source txn ↔ async projections? | `TXN-5`, `DR-006.3`, projection-engine §5 — named sync modes + lag metadata | Resolved |
| 10 | Crash recovery? | `TXN-2`, recovery.md — WAL replay + torn-tail truncate | Resolved |

**Projections**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 11 | Projection dependency representation? | `DR-006.2`, projection-engine §2 — lineage graph | Resolved |
| 12 | Column lineage? | projection-engine §2 — column-lineage catalog | Resolved |
| 13 | Incremental updates? | `DR-006.2` — delta-based maintenance | Resolved |
| 14 | High-fan-out updates? | projection-engine §3B; Gaps #17 — bounded decomposable aggregates | Provisional |
| 15 | Backfill coexisting with live writes? | projection-engine §9 — blue/green backfill | Resolved |
| 16 | Projection schema changes? | projection-engine; Gaps #22 — new-column backfill tooling | Provisional |
| 17 | Projection lag exposed? | projection-engine §5.3 — mandatory lag metadata | Resolved |
| 18 | Query-backed fields representation? | `QE-2`, `DR-006.4`; Gaps #24 — dedicated API | Resolved |
| 19 | Projections own partition strategy? | projection-engine §11 — colocation by anchor key | Resolved |
| 20 | Projection rebuilds safely? | projection-engine §9 — blue/green rebuild | Resolved |

**Indexing**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 21 | Which index types first? | `IDX-2` — primary-ID, hash, ordered (composite/covering as ordered extensions) | Resolved |
| 22 | Index updates ↔ WAL? | `IDX-4`, `IDX-6` — commit-time maintenance, WAL replay | Resolved |
| 23 | Indexes local to partitions? | indexing §11; Gaps #20 — keyspace placement open | Provisional |
| 24 | Index statistics collection? | `IDX-8`, `QE-4`; Gaps #21 — retention/refresh open | Provisional |
| 25 | Index creation and rebuilding? | `IDX-5` (online build), `IDX-6` (rebuild tool) | Resolved |

**Distribution**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 26 | How many virtual partitions? | `DR-007.6` — candidate 4096; Gaps #9 | Provisional |
| 27 | Routing? | `DR-007.7` — rendezvous/HRW + explicit epoch map (`hash % N` disallowed) | Resolved |
| 28 | Replica placement? | replication §9 — topology-aware placement | Resolved |
| 29 | Raft per partition group? | ADR-007 — per-partition Raft, RF=3 | Resolved |
| 30 | Partition migration? | distributed-architecture — snapshot + catch-up + epoch fencing | Resolved |
| 31 | Large tenants distributed? | `DR-007.8`/`DR-007.9` — bucketing, no forced tenant partitioning | Resolved |
| 32 | Hot partition detection & split? | `DR-007.6`, partitioning §6.4; Gaps #11 — automatic split deferred | Deferred |

**Execution**

| # | Question (`PLAN.md` §13) | Resolution | Status |
|---|---|---|---|
| 33 | Shard-per-core execution? | ADR-008 — yes, shared-nothing | Resolved |
| 34 | Cross-shard execution? | `QE-5`/`QE-6` — shard-local now; cross-shard deferred | Deferred |
| 35 | CPU affinity? | ADR-008 — CPU pinning + NUMA-aware | Resolved |
| 36 | Memory and cache ownership? | ADR-008 — per-shard ownership | Resolved |
| 37 | Async vs synchronous separation? | ADR-008 — sync local, async at the boundary | Resolved |

---

## Gaps and open questions

Undecided or provisional items, with current confidence. `[Assumption]` = unvalidated.
This list reconciles the open questions carried in the architecture docs; it does not invent
resolutions.

| # | Open question | Confidence | Owning doc / experiment |
|---|---|---|---|
| 1 | Exact bounded-JSON byte-ceiling defaults per column and overflow threshold/chunk size (candidate 4 KiB). | Low | data-model DM-2, record-format §12, Exp.1 |
| 2 | Explicit `Null` tag vs. dense null bitmap. | Medium | record-format §12, Exp.1 |
| 3 | CRC32 vs CRC32C vs xxHash for the record trailer. | Medium | record-format §12 |
| 4 | redb vs. an LSM (RocksDB/Fjall) as the final Phase-1 substrate; will B-tree amplification force a swap? | Medium-high → Low (final) | storage-engine §8.2, Exp.1/Exp.3 |
| 5 | Does redb's own durability replace the ReduntDB WAL, or complement it? | Low | storage-engine §8.2, recovery §3, Exp.3 |
| 6 | GC horizon policy and version-reclamation cadence. | Low | transaction-model §9, Exp.3 |
| 7 | Conflict-detection window bounds and explicit transaction size/lifetime limits. | Low | transaction-model §9, Exp.3 |
| 8 | Whether same-node multi-partition commits share one WAL frame group. | Low | transaction-model §9, Exp.3 |
| 9 | Is 4096 VPs the right fixed count for target clusters? | Medium | partitioning DR-007.6, Exp.7 |
| 10 | Rendezvous spread variance at small node counts vs. consistent hashing. | Low | partitioning DR-007.7, Exp.7 |
| 11 | Automatic hotspot detection / live VP splitting. | Deferred | partitioning §6.4, `PLAN.md` §13 Q32 |
| 12 | Raft library choice (OpenRaft vs `etcd-io/raft`) and its async/snapshot/membership fit. | Low | replication §14, Exp.8 |
| 13 | Single Raft log vs. a separate storage WAL; snapshot format. | Low | replication §14–§5, Exp.8 |
| 14 | Projection maintenance under replication: per-replica deterministic replay vs. leader-only + state shipping. | Medium | replication §13, Exp.8 |
| 15 | Adopt an HLC for cross-partition ordering, and how to bound clock skew. | Low | replication §14 |
| 16 | RF policy per keyspace, learners, witnesses. | Low | replication §14 |
| 17 | Aggregate spill/abort policy under high group cardinality. | Low | query-execution §8, Exp.4 |
| 18 | Cursor lifetime, snapshot-horizon interaction, cancellation. | Low | query-execution §8, Exp.5 |
| 19 | Plan-cache key normalization and invalidation triggers. | Low | query-execution §8, QE-4 |
| 20 | Whether index entries share the record keyspace (prefix-partitioned) or use a per-index keyspace. | Low | indexing §11, Exp.1/Exp.2 |
| 21 | Statistics retention/refresh triggers and collection cost on hot tables. | Low | indexing §11, IDX-8 |
| 22 | Full online type-migration tooling (new column + backfill). | Low | data-model §13 |
| 23 | Exact split of the Adopt/Adapt tag for projection read-consistency naming (Strong/Eventual labels are conceptual). | Low | transaction-model §6.3 |
| 24 | Whether query-backed fields are a dedicated API or a pretend column (design favors dedicated API). | Medium | projection-engine §3D, QE-2, Exp.5 |

---

## References

**Internal — research notes (`docs/inspirations/`):**
[`mongodb.md`](./mongodb.md) · [`postgresql.md`](./postgresql.md) ·
[`yugabytedb.md`](./yugabytedb.md) · [`cockroachdb.md`](./cockroachdb.md) ·
[`materialize.md`](./materialize.md) · [`scylladb.md`](./scylladb.md) ·
[`foundationdb.md`](./foundationdb.md) · [`tikv.md`](./tikv.md) ·
[`storage-engine-comparison.md`](./storage-engine-comparison.md).
Additional systems (`PLAN.md` §3.8) — dedicated notes:
[`tidb.md`](./tidb.md) · [`rocksdb.md`](./rocksdb.md) · [`cassandra.md`](./cassandra.md) ·
[`redis.md`](./redis.md) · [`surrealdb.md`](./surrealdb.md) · [`ferretdb.md`](./ferretdb.md) ·
[`duckdb.md`](./duckdb.md) · [`singlestore.md`](./singlestore.md) · [`pinot.md`](./pinot.md) ·
[`clickhouse.md`](./clickhouse.md).

**Internal — architecture (`docs/plans/architecture/`):**
[`reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md) (canonical) ·
[`data-model.md`](../plans/architecture/data-model.md) · [`record-format.md`](../plans/architecture/record-format.md) ·
[`storage-engine.md`](../plans/architecture/storage-engine.md) · [`indexing.md`](../plans/architecture/indexing.md) ·
[`transaction-model.md`](../plans/architecture/transaction-model.md) · [`projection-engine.md`](../plans/architecture/projection-engine.md) ·
[`query-execution.md`](../plans/architecture/query-execution.md) · [`partitioning.md`](../plans/architecture/partitioning.md) ·
[`distributed-architecture.md`](../plans/architecture/distributed-architecture.md) · [`replication.md`](../plans/architecture/replication.md) ·
[`recovery.md`](../plans/architecture/recovery.md) · [`rust-architecture.md`](../plans/architecture/rust-architecture.md) ·
[`phase-1-roadmap.md`](../plans/architecture/phase-1-roadmap.md).

**Internal — decisions (`docs/plans/decisions/`):**
[ADR-001 storage engine](../plans/decisions/ADR-001-storage-engine.md) ·
[ADR-002 record identifiers](../plans/decisions/ADR-002-record-identifiers.md) ·
[ADR-003 record format](../plans/decisions/ADR-003-record-format.md) ·
[ADR-004 indexing](../plans/decisions/ADR-004-indexing.md) ·
[ADR-005 transaction model](../plans/decisions/ADR-005-transaction-model.md) ·
[ADR-006 projection engine](../plans/decisions/ADR-006-projection-engine.md) ·
[ADR-007 partitioning](../plans/decisions/ADR-007-partitioning.md) ·
[ADR-008 concurrency model](../plans/decisions/ADR-008-concurrency-model.md).

**Primary external sources** (full citations live in the per-system research notes; key ones):
RFC 9562 (UUIDv7) · Ongaro & Ousterhout, *Raft* (USENIX ATC 2014) ·
DeCandia et al., *Dynamo* (SOSP 2007) · Karger et al., *Consistent Hashing* (STOC 1997) ·
Thaler & Ravishankar, *Rendezvous/HRW* (ToN 1998) · Berenson et al., *A Critique of ANSI SQL
Isolation Levels* (SIGMOD 1995) · Kung & Robinson, *On Optimistic Methods for Concurrency
Control* (TODS 1981) · McSherry et al., *Differential Dataflow* (CIDR 2013) · Murray et al.,
*Naiad* (SOSP 2013) · O'Neil et al., *LSM-Tree* (1996) · Zhou et al., *FoundationDB* (SIGMOD
2021) · Taft et al., *CockroachDB* (SIGMOD 2020) · Peng & Dabek, *Percolator* (OSDI 2010) ·
Corbett et al., *Spanner* (OSDI 2012) · Kulkarni et al., *Hybrid Logical Clocks* (2014) ·
Mohan et al., *ARIES* (TODS 1992) · Lehman & Yao, *Concurrent B-Trees* (TODS 1981) ·
Kraska et al., *Learned Indexes* (SIGMOD 2018).
