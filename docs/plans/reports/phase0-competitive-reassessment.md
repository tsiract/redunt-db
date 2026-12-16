# ReduntDB — Phase 0 Competitive Reassessment

> **Status:** Phase 0.2 research report (research + writing only; no source changes).
> **Directive fulfilled:** the *Mandatory Competitive Database Research and Validation*
> requirement of the Phase 0 reassessment (`PLAN.md` §3, §3.8, §5, §13).
> **Authoritative inputs:** `PLAN.md`; the canonical decisions in
> `docs/plans/architecture/reduntdb-overview.md` (ADR-001..009); the per-system deep-dives
> in `docs/inspirations/`; the benchmark evidence in `docs/plans/benchmarks/`.
> **Scope of this document:** reassess ReduntDB's proposed architecture against how
> comparable production databases actually work, state clearly what is proven and what is
> not, and record a decision-oriented verdict for every major ReduntDB proposal.

---

## 0. How to read this report

**Evidence tags.** Every non-obvious claim carries one of:

| Tag | Meaning |
|-----|---------|
| `[VERIFIED]` | Documented by an official source (official docs, maintainer material, a peer-reviewed paper) **or** directly measured in a recorded ReduntDB benchmark run. A source or `ENV-ID` is cited. |
| `[ASSUMED]` | A reasoned inference (structural/architectural), believed correct but **not yet validated** by a ReduntDB Phase 0 experiment. |
| `[UNVERIFIED]` | A claim encountered in the wider ecosystem that we could **not** confirm from a primary source; treated as an assumption, or dropped. |

**Verdict vocabulary** (used in the competitive matrix, §3): `ADOPT` (take the proven
mechanism essentially as-is), `ADAPT` (take the idea but change it for the flat-first model),
`DIFFERENTIATE` (the capability is ReduntDB's reason to exist and is absent or weak in the
reference systems), `DEFER` (out of Phase 0/1 scope; tracked, never silently dropped),
`REJECT` (deliberately not done, with the reason recorded).

**State of the repository at the time of writing.** This report supersedes any earlier
"documentation-only" status. The repo now contains a working Rust workspace
(`crates/`: `redunt-core`, `redunt-storage`, `redunt-index`, `redunt-tx`, `redunt-server`,
`redunt-bench`) and **measured** benchmark runs for Experiment 1 (record storage + codec),
Experiment 2 (indexing) and Experiment 3 (transactions + WAL). Experiments 4–7 and replay
crash-recovery are `pending`; RocksDB was **not** run (out of scope on the measurement host).
`docs/plans/phase-0-status.md` predates this and is now stale on the code/benchmark question;
this report reflects the actual current state.

**Non-negotiable honesty rule** (`PLAN.md` §14, `benchmarks/results.md` §1): no metric below
is estimated, interpolated, or borrowed from a vendor. Where a claim is not yet measured it is
labelled `[ASSUMED]` or `pending`.

---

## 1. Systems investigated and why each was chosen

Every system was studied for its **internal architecture**, not its feature marketing, and
each was selected because it is the reference for a **specific ReduntDB subsystem**. The
mapping below is deliberate: ReduntDB borrows from systems that embody the *exact* mechanism
under evaluation, and avoids mechanisms for which a strong production counter-example exists.

| System | Primary subsystem it informs for ReduntDB | Why it was chosen |
|--------|-------------------------------------------|-------------------|
| **PostgreSQL** | Storage/index/transaction/executor **layering**; WAL + checkpoint + redo; TOAST; JSONB; access-method plugin model | The cleanest example of independently swappable storage, index, MVCC and planner layers — the decomposition template ReduntDB copies — plus the canonical WAL/TOAST/JSONB precedents. |
| **MongoDB (WiredTiger)** | Flat/document records, ObjectId, change streams, shard-key/cluster balancing, `$merge` "materialized views" | Closest *packaged* analog to ReduntDB's positioning (schema-flexible, no mandatory FK, horizontal scale) and, crucially, a source of anti-patterns (jumbo chunks, `$lookup`, unbounded embedding) and the change-stream shape. |
| **CockroachDB** | Per-range Raft, leaseholder reads, serializable-by-default, hash-sharded indexes, DistSQL | The reference for the *cost* of distributed consistency and the reason ReduntDB keeps the write path local and defers distributed transactions. |
| **ScyllaDB (Seastar)** | **Shard-per-core, shared-nothing execution**; per-shard LSM; NUMA/CPU pinning; token/tablet partitioning; LWT | The single best reference for multicore execution (ADR-008) and a cautionary reference for leaderless LWW replication. |
| **Apache Cassandra** | Masterless ring, tunable consistency, per-column-family replication | Ancestor of ScyllaDB's partitioning and the reference for tunable consistency; its weak transaction/clock-skew model is a hazard ReduntDB avoids. |
| **FoundationDB** | **Ordered KV as a transactional foundation**; unbundled transactions; **tuple-layer order-preserving key encoding**; OCC; strict serializability | Proof that a minimal ordered KV + ACID core supports every higher abstraction, and the canonical order-preserving-key contract that ADR-004/ADR-009 need. |
| **TiDB / TiKV** | Stateless SQL over stateful KV; **multi-Raft regions**; MVCC-over-KV; Percolator 2PC; coprocessor pushdown; RocksDB leaf | The reference for KV-encoded rows/indexes, `key‖timestamp` MVCC layout, and region-level sharding — and for the round-trip amplification cost of PD/TSO. |
| **YugabyteDB** | Per-tablet Raft, HLC, intents/status table, control/data-plane split, interleaved colocation | Strongest distributed reference for ADR-007 (virtual-partition-style tablets + colocation + epoch fencing). |
| **RocksDB** | Embedded **LSM** substrate; write amplification; compaction; bloom filters; prefix seeks; WriteBatch | The industry default embedded LSM and the evaluated-but-not-chosen alternative behind ADR-001's `StorageEngine` trait. |
| **SQLite** | **Page-based B-tree table/index storage**; dynamic type affinity; WAL mode; `VACUUM`/autovacuum | No dedicated inspiration note existed, so it was researched externally. It is the clearest single-file, page-B-tree + rollback/WAL contrast to ReduntDB's design and a measurement comparator (`env-phase0-2026-12-17-a`). |
| **Materialize** | **Incremental view maintenance** (differential dataflow, `(data,time,diff)`, arrangements, frontiers) | The canonical mechanism behind ReduntDB's projection engine (ADR-006) and the reference for "propagate a small delta, never recompute". |
| **TiDB, Redis, SurrealDB, FerretDB, DuckDB, SingleStore, Pinot, ClickHouse** | Additional `PLAN.md` §3.8 systems: SQL-over-KV, in-memory latency, record-IDs+links, protocol layering, columnar/HTAP representation | Each contributes one architectural lesson (see §2 and `docs/inspirations/storage-engine-comparison.md` §6); the analytical systems chiefly inform **projection representation**, not the OLTP source path. |
| **redb / Fjall / sled** | Candidate durable single-node substrates | The concrete comparison behind ADR-001; redb chosen for Phase 1 (pure Rust, ACID, B-tree, low ops), Fjall measured as the LSM comparator. |

**Why this set is sufficient.** Together they cover both ends of every axis ReduntDB cares
about: page-B-tree vs LSM (`PostgreSQL`/`SQLite`/`redb` vs `RocksDB`/`Fjall`/`ScyllaDB`),
single-writer vs distributed (`PostgreSQL` vs `CockroachDB`/`TiKV`/`YugabyteDB`), shared vs
shared-nothing concurrency (`PostgreSQL` vs `ScyllaDB`), relational vs flat/document
(`PostgreSQL` vs `MongoDB`/`SurrealDB`), and recompute vs incremental derivation
(`PostgreSQL` MATVIEW vs `Materialize`). No subsystem under evaluation lacks at least one
strong production reference.

---

## 2. Research by subsystem

Each subsection compares the relevant systems, states what is **proven** versus **assumed**,
and connects it to the deciding ReduntDB record (ADR / architecture doc).

### 2.1 Storage engines — page-based vs LSM, binary formats, write amplification, compaction

- **Page-based B-tree (in place or copy-on-write).** PostgreSQL stores a relation as 8 KB
  pages holding tuples addressed by line pointers (`ctid`), with a Free Space Map, a
  Visibility Map, a shared buffer pool (clock-sweep eviction) and out-of-line **TOAST** for
  oversized values `[VERIFIED — PostgreSQL docs, `interdb.jp`]`. SQLite stores each table and
  each index as its own **B-tree over fixed-size pages** in one file: *table* b-trees are keyed
  by a 64-bit rowid and store row content in leaves; *index* b-trees store only key + rowid
  pointer, with overflow pages for large index keys `[VERIFIED — sqlite.org/fileformat.html]`.
  redb uses a **copy-on-write B-tree** in a single file with ACID transactions
  `[VERIFIED — cberner/redb]`.
- **LSM (log-structured merge).** RocksDB absorbs writes into a memtable (skiplist), flushes
  sorted, immutable **SSTs**, and merges them down levels with background compaction; it pays
  **write amplification** (a byte can be rewritten at each level) and can **stall** writes when
  compaction cannot keep up `[VERIFIED — RocksDB docs (memtable/SST/compaction)]`. ScyllaDB
  runs a **per-shard LSM** so compaction scales with cores `[VERIFIED — `docs/inspirations/scylladb.md`]`.
- **Binary record formats.** MongoDB's **BSON** is a length-prefixed typed tree that embeds
  field **names in every document** `[VERIFIED — bsonspec.org]`. PostgreSQL's **JSONB** stores
  JSON as a decomposed, key-deduplicated binary value `[VERIFIED — PostgreSQL docs]`.
  ReduntDB's compact binary record (header + sorted typed fields, varint/zigzag integers,
  trailing CRC32) is closer to the JSONB/Protobuf family than to BSON `[ASSUMED — record
  format is provisional until Experiment 1 fully validates it]`.
- **Measured ReduntDB evidence.** At the `S` tier (10,000 records, `env-phase0-2026-12-17-a`),
  warm point reads were sub-µs to low-µs (in-memory 0.2 µs, Fjall 0.5 µs, redb 1.0 µs, SQLite
  5.2 µs, p50); full forward range scans favoured the in-memory/B-tree paths (in-memory
  ≈19.0 M rows/s, redb ≈7.08 M, SQLite ≈5.63 M, Fjall ≈4.29 M); reopen cost differed sharply
  (SQLite ≈176 µs, redb ≈1,153 µs, Fjall ≈13,571 µs) `[VERIFIED — benchmarks/results.md §4,
  conclusions.md F3/F4/F5]`. Durable single-key writes were **sync-bound** and therefore not an
  engine-quality signal (redb ≈3.08 ms, Fjall ≈2.21 ms, SQLite ≈4.41 ms per record at one sync
  per write) `[VERIFIED — conclusions.md F1]`.
- **Write-amplification caveat.** ReduntDB's writes are *versioned* (new record version + WAL
  + index updates, ADR-005), which is append-like and *may* suit an LSM; this is why RocksDB /
  a custom LSM stay available behind the trait. The B-tree-vs-LSM write trade-off at 100k/1M/10M
  is **not yet measured** `[ASSUMED — conclusions.md decision gate "LSM-first vs B-tree-first:
  pending (one tier only)"]`.

### 2.2 Type systems — BOOLEAN, NULL, missing fields, arrays, JSON, schema evolution

- **Static vs dynamic typing.** PostgreSQL is statically typed per column with a fixed
  multicolumn schema and DDL-driven rewrites `[VERIFIED — PostgreSQL docs]`. SQLite uses
  **dynamic "manifest" typing**: each *value* carries its own **storage class**
  (`NULL, INTEGER, REAL, TEXT, BLOB`) and a column's declared type is only a **recommended
  affinity**, not an enforcement — "the type is recommended, not required"; `STRICT` tables
  (3.37.0+) opt into rigid enforcement `[VERIFIED — sqlite.org/datatype3.html]`. MongoDB's BSON
  adds explicit types (`ObjectId`, `Date`, `Decimal128`, `Binary`, `int32/int64`, `Timestamp`,
  `MinKey/MaxKey`) atop a schema-flexible document `[VERIFIED — bsonspec.org, mongodb manual]`.
- **NULL and missing fields.** In a fixed-schema system a missing field is illegal; SQL NULL is
  a storage class with three-valued logic. In MongoDB a missing field and an explicit `null`
  are distinct on-disk states. ReduntDB plans a per-record typed field array; whether to use an
  explicit `Null` tag or a dense **null bitmap** is an open, unvalidated choice
  `[ASSUMED — feature-analysis-matrix.md Gaps #2]`.
- **Arrays and JSON.** MongoDB indexes arrays via **multikey** indexes (one key per element —
  "index explosion") and caps documents at 16 MB `[VERIFIED — mongodb manual]`. PostgreSQL
  indexes arrays/JSONB with **GIN** and stores JSONB decomposed `[VERIFIED — PostgreSQL docs]`.
  ReduntDB keeps JSON as a **bounded field type** `JSON(n)` with a byte ceiling and bounded
  arrays, mirroring PostgreSQL's "JSONB is a *value*, not the record" stance
  `[VERIFIED — ADR-003; PostgreSQL docs]`. The exact byte ceiling/overflow threshold is
  `[ASSUMED — Gaps #1 (candidate 4 KiB)]`.
- **Schema evolution.** SQLite's `ALTER TABLE` is limited; PostgreSQL supports DDL but heavy
  changes rewrite tables. MongoDB is schema-flexible by construction. ReduntDB plans
  **versioned, tombstoning** schema evolution with full online type-migration tooling deferred
  `[ASSUMED — data-model DM-2; Gaps #22]`.
- **Bottom line.** ReduntDB's "typed values with a per-column total order, entries sorted by
  column ID rather than name" is a synthesis: it adopts PostgreSQL's *typed-value* discipline
  and JSONB-as-value stance while **avoiding** BSON's per-document field names and SQLite's
  silent-coercion hazard.

### 2.3 Indexes — B-tree, LSM indexes, hash, composite, partial, covering, bitmap

- **Indexes as independent structures.** In every reference system that supports secondary
  indexes, the index is a **separate structure** that the record does not embed: PostgreSQL
  stores `TID`s in pluggable access-method structures (B-tree, hash, GIN, GiST, SP-GiST, BRIN)
  `[VERIFIED — PostgreSQL docs]`; MongoDB stores separate WiredTiger B-trees (single, compound
  obeying the **ESR** Equality/Sort/Range rule, multikey, partial/filtered, TTL, wildcard, text,
  geospatial, hashed) `[VERIFIED — mongodb manual]`; FoundationDB/TiKV/CockroachDB/YugabyteDB
  encode index entries as ordinary **transactional KV pairs** `[VERIFIED — cockroachdb/tikv/
  foundationdb notes]`.
- **Index vs data ordering.** PostgreSQL B-tree supports equality, range and ordered scans plus
  left-prefix multicolumn rules; **covering/index-only** scans are enabled by the Visibility
  Map; **partial** and **expression** indexes index subsets/derived values `[VERIFIED —
  PostgreSQL docs]`. LSM engines accelerate index-like lookups with **Bloom filters**, **prefix
  seeks** and a **block cache** `[VERIFIED — RocksDB docs]`.
- **In-key vs separate keyspace.** TiKV/CockroachDB physically suffix MVCC timestamps in the
  key (`key‖timestamp`), so all versions of a key sort together and a "read at T" scans the
  chain `[VERIFIED — `inspirations/tikv.md` §2]`. ReduntDB mirrors this by storing MVCC versions
  **in the key** under `(table_id, record_id)` with a **descending `CommitTs`**
  `[VERIFIED — ADR-009; storage-engine §5.3]`.
- **The order-preserving encoding lesson (ADR-009).** FoundationDB's **tuple layer** shows the
  value of *one* canonical, order-preserving key encoding shared by every index, so equality and
  ordered comparison agree by construction `[VERIFIED — `inspirations/foundationdb.md`]`.
  ReduntDB adopted this and then hit the concrete hazard it protects against: **LEB128 varint is
  not lexicographically order-preserving** (16383 encodes `FF 7F` but 16384 encodes `80 80 01`),
  so `desc(varint(commit_ts))` returned the *wrong* latest version. The fix — a fixed-width,
  **bitwise-inverted 8-byte big-endian u64** for `commit_ts` — is ADR-009
  `[VERIFIED — ADR-009; storage-engine §5.2–§5.4]`.
- **Measured ReduntDB evidence.** Ordered point lookup p50 ≈266 ns and hash point lookup
  ≈305 ns on 10,000-entry indexes; a 100-wide ordered range ≈9.36 µs
  `[VERIFIED — benchmarks/results.md §5.1, env-17-a]`. Index **write** cost scales
  **near-linearly** in index count: maintaining four B-tree indexes costs ≈4.5× maintaining one
  (1.85 ms → 8.28 ms for the same 10,000 puts), no super-linear blow-up observed at this size
  `[VERIFIED — benchmarks/results.md §5.2, conclusions.md F6]`.
- **Deferred kinds.** Full-text, geospatial, inverted, bitmap and learned indexes are all
  documented in the reference systems but scoped **out** of Phase 0 `[DEFER — feature-analysis-
  matrix IDX-7]`.

### 2.4 Transactions — MVCC, OCC, locking, isolation, distributed transactions

- **MVCC models.** PostgreSQL keeps old row versions **in-place in the heap** (`xmin`/`xmax`
  tags), requiring `VACUUM` to reclaim and `freeze` to prevent XID wraparound; readers never
  block writers `[VERIFIED — PostgreSQL mvcc docs]`. MongoDB/WiredTiger uses per-document
  **update chains** with document-level optimistic conflict detection `[VERIFIED — WiredTiger
  docs, mongodb manual]`. TiKV/CockroachDB suffix the timestamp in the key `[VERIFIED]`.
  ReduntDB adopts **`CommitTs`-tagged snapshot version chains** with tombstones and a GC
  horizon `[VERIFIED — ADR-005]`.
- **Concurrency control.** PostgreSQL mixes MVCC with a heavyweight lock manager and, for
  serializable, **SSI** (Serializable Snapshot Isolation, ports & Grittner VLDB 2012)
  `[VERIFIED — PostgreSQL docs]`. FoundationDB and TiKV use **optimistic** validate-at-commit
  with abort/retry `[VERIFIED — foundationdb/tikv notes; Kung & Robinson TODS 1981]`.
  ReduntDB adopts **OCC + snapshot isolation**: reads validate against the snapshot at commit,
  write-write conflicts abort and retry (first-committer-wins), and conflicts are surfaced
  deterministically `[VERIFIED — ADR-005; M3 in TASKS.md F.2]`.
- **Isolation default.** CockroachDB and FoundationDB default to **serializable**;
  PostgreSQL defaults to read committed (SSI opt-in); MongoDB 4.0+ offers **snapshot**
  isolation `[VERIFIED — `inspirations/cockroachdb.md`/`foundationdb.md`/`mongodb.md`]`.
  ReduntDB's Phase 0 target is **snapshot isolation** on a single node; serializable is
  **deferred** `[VERIFIED/DEFER — ADR-005]`.
- **Distributed transactions.** Cross-node commit via Raft-per-range + **2PC** (TiKV's
  Percolator, CockroachDB) or an unbundled resolver tier (FoundationDB) is powerful but brings
  round-trip amplification and retry storms `[VERIFIED — cockroachdb/tikv/foundationdb notes]`.
  ReduntDB keeps scopes 1–3 (single record, one partition, same-node multi-partition) local with
  **no global coordinator on the write path**, and **defers** scopes 4–5
  `[VERIFIED/DEFER — ADR-005, TXN-4/TXN-6]`.
- **Measured ReduntDB evidence.** M3 (`env-phase0-2026-12-17-b`): a single-record in-memory
  transaction p50 ≈627 µs / ≈1,552 tx/s (one WAL `fsync`), a redb-backed transaction
  ≈923 µs / ≈1,034 tx/s (two durability barriers); snapshot MVCC reads ≈0.41 µs /
  ≈2.37 M reads/s single-threaded; **four concurrent readers ≈697 k reads/s with readers taking
  no lock** `[VERIFIED — benchmarks/results.md §6]`.
- **Honesty ledger.** ADR-005's guarantee-documentation rule (never claim ACID from a simple
  successful-write test) is honoured: M3 claims **snapshot isolation only**, with **no garbage
  collection, no distributed commit, and no power-loss durability claim** (process-crash only)
  `[VERIFIED — benchmarks/results.md §6 caveats; TASKS.md F.2]`.

### 2.5 WAL & recovery — commit protocols, replay, durability, crash recovery

- **WAL + checkpoint + redo.** PostgreSQL writes every change to the WAL (LSN-numbered redo
  records) before the heap page, uses `full_page_writes` against torn pages, and replays from
  the last checkpoint on recovery; `synchronous_commit` trades latency for durability
  `[VERIFIED — PostgreSQL wal / wal-internals docs]`. RocksDB appends to a WAL before the
  memtable and records LSM shape in a MANIFEST `[VERIFIED — RocksDB docs]`. FoundationDB
  recovers by **log replay** `[VERIFIED — foundationdb note]`.
- **Torn-tail handling.** ReduntDB's WAL uses a file header + **length-prefixed, CRC32-protected
  frames** with explicit record types (`Begin/Put/Delete/Commit/Abort/Checkpoint`), and
  distinguishes a **torn tail** (truncate and stop) from mid-log corruption
  `[VERIFIED — M3 `redunt-tx/src/wal.rs`; TASKS.md F.2]`. This is the ARIES/PostgreSQL pattern
  (Mohan et al. TODS 1992) narrowed to Phase 0 scope.
- **Commit ordering vs visibility.** M3 appends frames → appends the commit marker → **`fsync`s
  the WAL** → applies the batch → publishes the new `visible_ts` → returns success; a commit is
  acknowledged **only after** its durability barrier completes `[VERIFIED — benchmarks/
  results.md §6]`. This is exactly the "WAL before state machine" ordering PostgreSQL and
  RocksDB use.
- **Measured ReduntDB evidence.** The raw WAL per-commit `fsync` p50 was **2,206.68 µs**; a
  single `fsync` over a 1.12 MB batch ≈2.65 ms; WAL append (no sync) ≈69.8 MB/s; batch commit
  of 10,000 rows amortised to one barrier → **352,791 rows/s**; WAL replay recovery
  ≈1.37 M–2.47 M records/s (WAL 84 KB → 1.69 MB, committed=1, discarded=0)
  `[VERIFIED — benchmarks/results.md §6]`. The ≈2,206 µs figure independently corroborates the
  Phase 0.2 Fjall `fdatasync` measurement (§2.1), confirming the **durability barrier, not the
  code, dominates every committed-write row on this host** `[VERIFIED — conclusions.md]`.
- **Open question.** Whether/how much logical durability to delegate to redb's own WAL is
  explicitly unresolved `[ASSUMED — Gaps #5; recovery §3]`.

### 2.6 Projections — materialized views, incremental view maintenance, denormalization

- **Where the reference systems land.** PostgreSQL materialized views are refreshed by
  **full recomputation** (`REFRESH MATERIALIZED VIEW`) with no dependency tracking
  `[VERIFIED — PostgreSQL docs]`. MongoDB has **no first-class materialized views**; they are
  emulated with `$merge` (incremental) or `$out` (full replace) driven by an external
  scheduler, with **no lineage, no lag metadata, and no sync-mode contract**
  `[VERIFIED — mongodb `$merge` docs]`. ScyllaDB/Cassandra offer only partial, non-automatic
  views. TiKV/TiDB surface changes via TiCDC rather than maintained views
  `[VERIFIED — inspiration notes]`.
- **The canonical mechanism.** Materialize models every view as a multiset of
  **`(data, time, diff)`** triples (differential dataflow) and maintains it **incrementally**:
  an update is a `−1`/`+1` delta, not a destructive write; **arrangements** are indexed,
  retained collections shared by many operators; a **frontier** bounds progress
  `[VERIFIED — `inspirations/materialize.md`; McSherry et al. CIDR 2013; Murray et al. SOSP 2013]`.
- **What ReduntDB adopts vs avoids.** ReduntDB adopts the **ideas** — first-class persistent
  projections (DR-006.1), **delta-based incremental maintenance** (DR-006.2), a
  **column-lineage** dependency graph (§2.6/§2.7), three **sync modes** ATOMIC/ASYNC/DEFERRED
  (DR-006.3), and on-demand query-backed fields (DR-006.4) `[VERIFIED — ADR-006; overview §3.3]`.
  It **avoids** embedding the Timely/Differential runtime, keeping all state in memory,
  always-on reactive maintenance, and **unguarded many-to-many incremental joins** (which risk
  Materialize-style blow-up) `[VERIFIED — `inspirations/materialize.md` §11; ADR-006]`.
- **Denormalization.** ReduntDB's `REFERENCES` field is **source-field materialization, NOT a
  foreign key** — it copies a value (possibly across records) so reads avoid joins, the same
  effect MongoDB achieves with manual denormalization and PostgreSQL with a join, but made
  first-class and maintained `[VERIFIED — overview §3.3]`. This is the differentiator: no
  reference system ships a lineage-aware, incrementally maintained read model as a first-class
  object with an explicit freshness contract `[ASSUMED — the *capability gap* is documented
  across notes; that ReduntDB's implementation will out-perform recompute is unmeasured, Exp4
  pending]`.

### 2.7 Change streams — CDC, durable offsets, replay, ordering, consumer recovery

- **Reference mechanisms.** MongoDB **change streams** are a resumable, ordered change feed
  built on the oplog plus a `$changeStream` aggregation stage with **resume tokens**; ordering
  is per shard `[VERIFIED — mongodb changeStreams docs]`. PostgreSQL exposes changes via
  **logical decoding** (publication/subscription), per-subscription ordered but with no global
  transaction atomicity across subscribers and no DDL replication `[VERIFIED — PostgreSQL
  logical-replication docs]`. TiCDC provides a changefeed from TiKV
  `[VERIFIED — inspiration notes]`.
- **What ReduntDB needs and adopts.** The projection pipeline is exactly a change stream:
  `source update → transactional WAL/commit log → change event → dependency registry →
  affected projection resolver → incremental update → projection indexes updated`
  `[VERIFIED — overview §3.3]`. ReduntDB adopts a **commit-log change-event feed** with
  resumable, ordered, replayable events (MongoDB change-stream shape / PostgreSQL logical
  decoding) as the backbone of both projection maintenance and crash recovery (`B.11`)
  `[VERIFIED — ADR-006]`.
- **Durable offsets & consumer recovery.** MongoDB's **resume tokens** are the model for
  durable consumer offsets; ReduntDB recovers a projection by **resuming from the last applied
  source commit** (Materialize's "recover by reconstitution") `[VERIFIED — materialize note §7;
  recovery.md]`. Whether projection maintenance replays deterministically **per replica** or runs
  **leader-only with state shipping** is an open question `[ASSUMED — Gaps #14]`.

### 2.8 Horizontal scaling — sharding, virtual partitions, replication, rebalancing

- **Node-count-coupled vs decoupled routing.** MongoDB maps **shard-key ranges → chunks →
  shards** via config servers; monotonic keys create single-shard hotspots and unsplittable
  "jumbo chunks" block balancing `[VERIFIED — mongodb sharding docs]`. Cassandra/ScyllaDB use a
  **token ring / vnodes / tablets**, but the classic token model is coupled to node count
  `[VERIFIED — inspiration notes]`. TiKV uses **Regions** (split/merge) with a PD scheduler;
  CockroachDB/YugabyteDB use **ranges/tablets** with Raft per shard and leaseholders
  `[VERIFIED — cockroachdb/tikv/yugabytedb notes]`.
- **What ReduntDB adopts.** A **fixed virtual-partition count** (candidate 4096) independent of
  node count, **rendezvous/HRW** placement, an **epoch-stamped explicit partition map**,
  **ownership epochs / fencing tokens**, and `hash(key) % node_count` explicitly **disallowed**
  `[VERIFIED — ADR-007; DR-007.6/7.7]`. Adding/removing a node reassigns whole VPs, moving the
  minimum necessary data `[VERIFIED — overview §3.5]`.
- **Identity ≠ routing ≠ location.** Record ID (UUIDv7) is global and permanent; the partition
  key maps to a logical VP; the map maps VPs to physical nodes; moving a record never changes
  its ID `[VERIFIED — overview §3.5, ADR-007 §8.1]`. This is a deliberate contrast with
  CockroachDB/TiKV where the primary key is load-bearing for locality.
- **Colocation & hot tenants.** Related records (`orders`/`order_items`/`order_flat`) are
  colocated by a shared key (Mirrors YugabyteDB **interleaved tables** *and* CockroachDB's
  warning that colocation enables local transactions but can create hotspots); **bucketing**
  bounds oversized keys/tenants (Mirrors CockroachDB **hash-sharded indexes**); tenant
  partitioning is **not** forced `[VERIFIED — partitioning §6.1; DR-007.8/7.9]`.
- **Replication.** Per-partition **Raft groups (RF=3)**, leader-based quorum writes, leaseholder
  local reads, bounded-stale follower reads reporting their staleness, **no single global
  consensus group**, and a control-plane/data-plane split `[VERIFIED — ADR-007; replication
  §3–§4]`. ReduntDB **avoids** ScyllaDB/Cassandra leaderless **LWW** replication (no snapshot
  isolation; clock-skew update loss) `[VERIFIED — scylladb note §11]`.
- **Not yet measured.** Records-moved-on-rebalance under stable hashing vs `hash % N` is
  **pending** (Exp7) `[ASSUMED — results.md §10]`.

### 2.9 Concurrency — shard-per-core, thread-per-request, async, lock contention

- **Execution unit.** PostgreSQL is **process-per-connection** sharing a buffer pool and lock
  manager — operationally heavy and cache-synchronization-bound `[VERIFIED — PostgreSQL docs]`.
  ScyllaDB runs **shard-per-core, shared-nothing** with CPU pinning and per-shard memory/IO,
  using a cooperative event loop and bounded queues `[VERIFIED — scylladb note §6]`. FoundationDB
  runs many specialized single-purpose processes `[VERIFIED — foundationdb note §11]`. MongoDB
  shares a WiredTiger cache across threads.
- **What ReduntDB adopts.** **Shard-per-core, shared-nothing**: one shard per core owning its
  partitions, cache and indexes; **synchronous local** execution for storage ops; **async
  (Tokio) only at the boundary** (network/IO/cross-shard); **bounded cross-shard queues** giving
  backpressure; NUMA-aware placement; a **modular monolith**, not microservices
  `[VERIFIED — ADR-008]`. This is the ScyllaDB model.
- **Known hazard.** The cooperative-scheduling hazard — a long task starving its core — is
  explicitly mitigated by bounding per-shard work and offloading heavy background jobs
  `[VERIFIED — scylladb note §11; phase-1-roadmap §5]`.
- **Measured ReduntDB evidence (partial).** M3 shows readers scale **without a lock**: four
  concurrent readers ≈697 k reads/s (vs ≈2.37 M single-threaded — throughput drops because the
  guest has only 2 logical cores); commits serialize on a single manager-level `commit_lock`
  critical section (assign ts → append WAL → fsync → apply → publish), so
  `concurrent_writers ×4` p99 ≈37 ms reflects queueing behind that section plus the shared `fsync`;
  **no global lock spans the whole database** `[VERIFIED — benchmarks/results.md §6 caveats]`.
  Full **shard-per-core scaling** is **pending** (Exp6) `[ASSUMED — results.md §9]`.

### 2.10 Query planning — cost estimation, statistics, index selection, execution plans

- **Reference approaches.** PostgreSQL uses a mature **cost-based** planner with statistics,
  parallel plans, and partition pruning `[VERIFIED — PostgreSQL docs]`. MongoDB uses a
  **cost model + plan racing** (multi-planner) with a plan cache keyed on query shape;
  execution distinguishes `COLLSCAN`/`IXSCAN` and can intersect indexes `[VERIFIED — mongodb
  query-plans docs]`. TiKV pushes predicates down via a **coprocessor**; CockroachDB uses
  distributed **DistSQL** `[VERIFIED — tikv/cockroachdb notes]`.
- **What ReduntDB adopts.** A **flat pipeline** — index seek/scan → filter → projection pruning
  → sort (elided when the sort key is an index prefix) → limit — with **predicate pushdown**
  into index prefixes/ranges, a **heuristic-first planner with a plan cache**, converging toward
  costing `[VERIFIED — QE-1/QE-3/QE-4]`. It deliberately **rejects join-first execution**
  `[VERIFIED — QE-1]`.
- **Deferred.** Cross-shard query execution (CockroachDB DistSQL) and a complete SQL engine with
  JOINs are deferred `[DEFER — QE-5/QE-6]`. Statistics retention/refresh and plan-cache
  normalization/invalidation triggers are open `[ASSUMED — Gaps #19/#21]`.

### 2.11 Operations — vacuum, GC, compaction, observability, online migration

- **Reference operational costs.** PostgreSQL's biggest operational burden is **VACUUM /
  autovacuum** plus **XID-wraparound freezing** driven by in-heap MVCC bloat, and its
  process-per-connection model pushes users toward pooling middleware `[VERIFIED — PostgreSQL
  docs]`. SQLite's `VACUUM` rebuilds the whole file into a temp copy and needs up to **2× the
  database size** in free disk; `auto_vacuum` has modes `NONE` (default — free pages reused),
  `FULL`, and `INCREMENTAL`, and **the mode cannot be changed after data exists without running
  `VACUUM`** `[VERIFIED — sqlite.org pragma.html / VACUUM docs]`. RocksDB's compaction is a
  background daemon with a large tuning surface `[VERIFIED — RocksDB docs]`. FoundationDB and
  CockroachDB/TiKV are powerful but operationally heavy multi-service deployments
  `[VERIFIED — inspiration notes]`.
- **What ReduntDB adopts.** **Low operational complexity**: redb's single file with **no
  compaction daemon** and predictable recovery; a **pure-Rust build with no C++ toolchain**; a
  **modular monolith** with no mandatory network hop between query and storage
  `[VERIFIED — storage-engine-comparison §5; ADR-001/ADR-008]`. Observability (metrics, health,
  projection-lag inspection, placement inspection, backup/restore) is planned in WS10
  `[VERIFIED — phase-1-roadmap WS10]`.
- **GC / version reclamation.** ReduntDB plans GC at the snapshot horizon (reclaim versions no
  snapshot can see), swapping with the substrate `[VERIFIED — ADR-005; storage-engine §6]`.
  **GC is not yet implemented** (deliberate — snapshot safety demonstrated first), so recovery
  replay currently includes every retained version `[VERIFIED — benchmarks/results.md §6 caveats;
  TASKS.md F.2]`. Horizon policy and conflict-window bounds remain open `[ASSUMED — Gaps #6/#7]`.
- **Online migration.** Online index build (PostgreSQL `CREATE INDEX CONCURRENTLY` analog) and
  blue/green projection rebuild/backfill are adopted `[VERIFIED — IDX-5, projection-engine §9]`;
  full online type-migration tooling is deferred `[DEFER — Gaps #22]`.

---

## 3. Competitive architecture matrix

One row per major ReduntDB proposal/subsystem. `Recommendation ∈ {ADOPT, ADAPT, DIFFERENTIATE,
DEFER, REJECT}`. This matrix is the decision-oriented summary of §2 and of the ADRs; where the
ADRs are Provisional the recommendation is likewise provisional.

| Problem | Existing solution | Existing limitation | ReduntDB proposal | Trade-offs | Recommendation |
|---|---|---|---|---|---|
| Storing application-shaped data without normalization | Relational tables + normalization + FKs (PostgreSQL); document trees (MongoDB BSON) | Relational-first forces decomposition and JOIN-heavy reads; document trees embed field names per record and hit 16 MB / unbounded-array anti-patterns | **Flat, self-contained records with globally unique IDs**; no mandatory FK/normalization/JOIN as foundation; SQL-like filter/sort/agg still allowed | Read-time joins become the application's or projection's responsibility; loses declarative FK integrity and mature relational tooling | **DIFFERENTIATE** |
| Providing denormalized/derived read models | PostgreSQL MATVIEW (`REFRESH`, full recompute); MongoDB `$merge` (manual, untracked) | Full recompute is expensive; MongoDB's emulation has no lineage, no lag metadata, no sync-mode contract | **First-class physical projections**: persistent, independently indexed, incrementally maintained read models; sources remain authoritative | Maintenance pipeline is complex (dependency graph, deltas, recovery); must avoid Materialize-style incremental-join blow-up | **DIFFERENTIATE** |
| Knowing what a derived value depends on | Ad-hoc application code; Materialize operator graph (implicit) | No user-visible, inspectable dependency model in mainstream DBs | **Column-lineage dependency catalog** as a first-class object | Catalog must stay correct under schema evolution; adds metadata and rebuild complexity | **DIFFERENTIATE** |
| Accessing large child collections without embedding them | MongoDB `$lookup` at query time; PostgreSQL JOIN; Materialize incremental join (blow-up risk) | `$lookup`/JOIN recompute per query; unbounded embedding hits limits; incremental joins can blow up | **Query-backed fields (`QUERY MIMIC`)**: store a compiled query definition, resolve on demand with filters/sort/keyset pagination/limits/timeouts/snapshot awareness | On-demand resolution costs per read; must have the right index; is not a materialized value | **DIFFERENTIATE** |
| Secondary indexes without coupling to the record | Separate index structures (PostgreSQL access methods; MongoDB WiredTiger B-trees; FDB/TiKV/Cockroach KV index entries) | Write amplification grows with index count; specialized types are heavy to maintain | **Independent, commit-time-maintained modular `Index` trait** (hash + ordered, composite/covering as ordered extensions) over one canonical `IndexKey` | Commit-time maintenance multiplies write cost (~4.5× for 4 B-tree indexes, measured); must keep indexes consistent with WAL/recovery | **ADOPT** |
| Globally unique IDs without a central allocator | MongoDB ObjectId (client-gen, ~seconds sortable); Snowflake (worker allocator); sequences (PostgreSQL) | ObjectId is BSON-specific and only second-granularity sortable; Snowflake needs per-worker allocation; sequences don't distribute | **UUIDv7** (128-bit, time-sortable, no central allocator, fixed 16-byte width at a known header offset) | Time-sortability creates a monotonic-write hotspot (needs bucketing); 16 B is wider than an int; cost vs ObjectId unmeasured | **ADOPT** |
| Partitioning that survives node-count changes | MongoDB shard-key ranges/chunks (node-coupled, jumbo chunks); token ring/vnodes/tablets; Raft ranges/regions/tablets | Classic token ring is node-count coupled; MongoDB shard keys are near-immutable and hot ranges can stall balancing | **Fixed virtual partitions (~4096) + rendezvous/HRW + node-count-independent epoch-stamped partition map**; `hash % node_count` disallowed; ownership epochs/fencing tokens | Fixed VP count must be chosen well; rendezvous spread variance at small N unverified; auto VP split deferred | **ADAPT** |
| Using modern multicore hardware efficiently | PostgreSQL process-per-connection shared buffer pool; ScyllaDB shard-per-core shared-nothing; FoundationDB many specialized processes | Process-per-connection is heavy and cache-sync-bound; many-process designs are operationally heavy | **Shard-per-core, shared-nothing** execution; synchronous local, async only at the boundary; bounded cross-shard queues; NUMA-aware; modular monolith | Cooperative-scheduling starvation risk; per-shard ownership complicates cross-shard work; scaling unmeasured (Exp6 pending) | **ADOPT** |
| Compact, deterministic record encoding | BSON (names per record); PostgreSQL heap tuple + TOAST; KV-encoded rows | BSON wastes space on repeated field names; heap tuples carry fixed overhead; JSON-as-everything is verbose | **Typed binary records**: header + sorted typed field array, varint/zigzag, trailing CRC32; JSON only as bounded `JSON(n)`; out-of-line overflow (TOAST-like) | Schema-dependent decode needs a catalog; format provisional until Exp1 fully validates; exact null/CRC/JSON ceiling choices open | **ADAPT** |
| Making derived-data freshness explicit | MongoDB read/write concern; Materialize frontier / `AS OF` | Mainstream DBs have no first-class "projection freshness" contract; staleness can be silent | **Configurable consistency modes** ATOMIC / ASYNC / DEFERRED, each with a documented guarantee and **mandatory lag metadata**; never silent staleness | Three modes = three correctness stories to test; ATOMIC couples projection latency to source commits | **DIFFERENTIATE** |
| Transactional boundaries across nodes | Percolator/2PC + Raft-per-range (TiKV/CockroachDB); unbundled resolver (FDB); single-writer primary (PostgreSQL) | Distributed commit adds round-trip amplification, retry storms, and coordinator complexity | **Local-first** transaction scopes 1–3 (record / partition / same-node multi-partition); **no global coordinator on the write path**; distributed scopes 4–5 deferred | No cross-node atomicity in Phase 0/1; applications must be colocation-aware | **DEFER** |
| Durable single-node substrate | redb (COW B-tree, pure Rust); Fjall/RocksDB (LSM); sled | LSM pays write amplification/compaction/tuning; redb B-tree is less write-optimized; rocksdb needs a C++ toolchain | **Pluggable `StorageEngine` trait; Phase 1 = redb** (pure Rust, ACID, MVCC snapshots, low ops); RocksDB/custom LSM evaluated alternatives | COW B-tree write path may cap versioned-write throughput; must allow swapping without leaking substrate types upward | **ADOPT** |
| Durability and crash recovery | PostgreSQL WAL + checkpoint + redo + torn-page guard; RocksDB WAL + MANIFEST; ARIES | Single-node WAL recovery is proven but must be tuned; torn tail vs corruption must be distinguished | **Length-prefixed CRC32 WAL frames** + torn-tail truncate; commit acknowledged only after WAL `fsync`; replay for records/versions; indexes rebuilt or replayed | Overhead of a durability barrier per commit (~2.2 ms here, measured); how much to delegate to redb's own durability unresolved | **ADOPT** |
| Streaming changes for downstream consumers/projections | MongoDB change streams (resume tokens); PostgreSQL logical decoding; TiCDC | Ordering is per-shard; no cross-subscriber global atomicity; DDL not replicated | **Commit-log change-event feed**: resumable, ordered, replayable; drives projection maintenance and recovery | Deterministic per-replica replay vs leader-only state shipping undecided; offset/ordering guarantees still to be specified | **ADOPT** |
| Composite / covering index access | MongoDB ESR compound; PostgreSQL multicolumn + covering/index-only scans (Visibility Map) | Ordering rules are error-prone; covering needs freshness guarantees | **Composite prefix scans + covering indexes** as extensions of `OrderedIndex` | Covering reads must respect version freshness; write cost scales with index width | **ADOPT** |
| Replication and failover | Raft per range/tablet/region; MongoDB replica sets + election terms; leaderless LWW (Cassandra/ScyllaDB) | LWW loses updates under clock skew and offers no snapshot isolation; global consensus is a bottleneck | **Per-partition Raft groups (RF=3)**, leader quorum writes, leaseholder local reads, bounded-stale follower reads that report staleness, no single global group | Operationally heavier than a single primary; lease/follower-read staleness must be bounded and reported | **ADAPT** |
| Reclaiming dead data | PostgreSQL VACUUM/autovacuum + freezing; SQLite VACUUM/auto_vacuum; LSM compaction | PostgreSQL vacuum lags and bloats; SQLite needs 2× disk and a mode change needs VACUUM; LSM compaction tunes poorly | **GC at the snapshot horizon**; substrate-swappable compaction; version recycling deferred until snapshot safety is proven | GC not implemented yet (replay keeps all versions); horizon/conflict-window policy open | **ADAPT** |
| Online index creation / rebuilds | PostgreSQL `CREATE INDEX CONCURRENTLY`; online schema change (CockroachDB) | Online builds consume resources and need careful visibility handling | **Online index build state machine** + rebuild tool; **blue/green projection rebuild** with live-write-compatible backfill | More states to test; backfill must not stall foreground writes | **ADOPT** |
| Evolving schema online | PostgreSQL DDL (some rewrites); SQLite limited ALTER; MongoDB schema-flexible | Heavy DDL rewrites and lock windows; limited ALTER; no versioned semantics | **Versioned, tombstoning schema evolution**; bounded `JSON(n)` as the flexible escape hatch | Full online type-migration tooling deferred; catalog/versioning must stay correct | **ADAPT** |
| Query planning | PostgreSQL cost-based + stats; MongoDB multi-planner + plan cache; pushdown (TiKV coprocessor) | Cost models misestimate under correlation/stale stats; join-first plans are costly | **Heuristic-first planner with stats + plan cache**, predicate pushdown to index; flat pipeline, sort elided on index prefix | Heuristic plans can be suboptimal; statistics retention/refresh and cache invalidation open | **ADAPT** |
| Honest guarantees | PostgreSQL isolation levels; MongoDB read/write concern; FDB documented limits | Engines sometimes over-claim; guarantees depend on configuration | **Guarantee-documentation ledger**: state exactly which guarantees each prototype provides (SI only, no GC, no distributed commit, process-crash ≠ power-loss) | Restricts marketing; forces explicit scoping of every claim | **DIFFERENTIATE** |
| Operational shape | PostgreSQL process-per-connection; FoundationDB/CockroachDB/TiKV multi-service deployments | Heavy process/service models; large tuning surfaces | **Modular monolith**, pure-Rust, no C++ toolchain, no microservices, no mandatory query↔storage network hop, minimal knobs | Fewer scaling levers; monolith boundary discipline required | **DIFFERENTIATE** |
| Specialized indexes (full-text, geo, inverted, bitmap, learned) | PostgreSQL GIN/GiST/SP-GiST/BRIN; MongoDB text/geo/wildcard; columnar bitmap | Heavy maintenance cost and large scope | Explicitly **not implemented in Phase 0** | Missing capabilities until prioritized by workload | **DEFER** |
| Cross-shard query execution & full SQL/JOINs | CockroachDB DistSQL; PostgreSQL executor | Distributed execution and a full SQL planner are large surfaces | **Deferred** — shard-local execution now | No cross-shard queries initially; limits read patterns | **DEFER** |
| Custom LSM / custom Raft | Build-our-own for full control | High cost; easy to build a subtly incorrect storage/consensus layer | **Not written** unless measurements prove existing engines/libraries fail a quantified requirement | Dependence on redb/OpenRaft/etcd-io-raft | **REJECT** |
| JSON/BSON as the mandatory physical encoding; unbounded embedding | MongoDB BSON document tree | Repeated field names; unbounded arrays/monotonic hotspots | **Rejected**: JSON only as bounded `JSON(n)`; large children behind query-backed fields | Slightly less "schemaless" ergonomics | **REJECT** |
| Global 2PC coordinator on the ordinary write path | Percolator/2PC + PD/TSO in the hot path | Round-trip amplification and coordinator bottleneck for every write | **Rejected**: keep the ordinary write path local | No distributed atomicity without the deferred distributed layer | **REJECT** |

---

## 4. Prototype and benchmark validation

This section states, for each measurable ReduntDB claim, whether it is **validated now** by a
recorded measurement, or must be **documented as a required future experiment**. All measured
values are drawn from `docs/plans/benchmarks/results.md` (Exp1 = record storage + codec,
Exp2 = indexing, Exp3 = transactions/WAL). Exp4–Exp7 and replay crash-recovery are `pending`.
No number was estimated or borrowed. **Measured** rows cite the recorded `ENV-ID`; **pending**
rows cite the experiment that must produce them.

| Measurable claim | Where it would be decided | Status now | Evidence / required experiment |
|---|---|---|---|
| **Typed binary record encoding** (encode/decode cost, bytes/record) | Exp1 `record_codec` | **MEASURED** | encode p50 **86 ns**, decode p50 **256 ns** (90 B/rec, n = 200,000), `env-phase0-2026-12-17-a`; decode ≈3× encode (CRC32 + `Value` construction). Format *correctness/space* vs BSON/ObjectId is a separate, still-open comparison. |
| **Storage substrate** — read/write/scan/reopen vs comparators | Exp1 `storage_compare` | **MEASURED (S tier only)** | point_get p50: in-mem 0.2 µs / Fjall 0.5 / redb 1.0 / SQLite 5.2 µs; range_scan: redb ≈7.08 M, SQLite ≈5.63 M, Fjall ≈4.29 M rows/s; recovery reopen: SQLite 176 µs, redb 1,153 µs, Fjall 13,571 µs; durable insert_single p50: Fjall 2,206.7 / redb 3,077.3 / SQLite 4,413.9 µs (all sync-bound). `env-phase0-2026-12-17-a`. RocksDB **not run** (out of scope on host). |
| **LSM-first vs B-tree-first** for versioned writes | Exp1 write/read/scan matrix **across tiers** | **PENDING** | Only the `S` (10k) tier measured; 100k/1M/10M tiers, cold-cache and concurrency runs not done (`conclusions.md` decision gate: "pending (one tier only)"). Required: re-run all engines at larger tiers, ideally including RocksDB on an adequate host. |
| **Index write overhead** (cost of maintaining N indexes) | Exp2 `index_write` | **MEASURED (S tier only)** | One B-tree index 1.85 ms vs four B-tree indexes 8.28 ms for the same 10,000 puts → **≈4.5×, near-linear** in index count; composite/covering rows and the 1M tier `pending`. |
| **Index read paths** (hash vs ordered; point vs range) | Exp2 `index_lookup` | **MEASURED (S tier only)** | ordered point lookup 266 ns, hash point lookup 305 ns, 100-wide ordered range 9.36 µs over 10,000-entry indexes. Larger-tier behaviour `pending`. |
| **UUIDv7 storage/index cost** vs ObjectId-like IDs | Exp1 ID-overhead run | **PENDING** | No dedicated measurement exists; this is `[ASSUMED]` (feature-analysis-matrix `A.2`). Required: insert-throughput + index-size + cache-locality comparison of UUIDv7 vs a 12-byte ObjectId-like key at matched durability. |
| **WAL commit latency / durability cost** | Exp3 `transactions` | **MEASURED** | WAL per-commit `fsync` p50 **2,206.68 µs**; one `fsync` over 1.12 MB ≈2.65 ms; `env-phase0-2026-12-17-b`. Independently corroborated by the Phase 0.2 Fjall `fdatasync` ≈2,206 µs. |
| **Batching removes the per-op sync penalty** | Exp1 `batch_insert` + Exp3 `batch commit` | **MEASURED (single-sample)** | batch_insert of 10,000: in-mem ≈4.95 M, Fjall ≈1.12 M, SQLite ≈648 k, redb ≈473 k ops/s; Exp3 batch commit ≈**352,791 rows/s** on one barrier. Single-sample → no error bars. |
| **Single-node transaction + snapshot-read cost** | Exp3 `transactions` | **MEASURED** | single-record tx p50 ≈627 µs (memory) / ≈923 µs (redb, two barriers); snapshot read ≈0.41 µs / ≈2.37 M reads/s; four readers ≈697 k reads/s (lock-free). `env-phase0-2026-12-17-b`. |
| **Crash recovery / WAL replay** | Exp3 replay + `redunt-tx/tests/recovery.rs` | **PARTIALLY MEASURED** | Replay rate ≈1.37 M–2.47 M rec/s by WAL size; **process-crash** (SIGABRT child termination) demonstrated. **Power-loss** durability **not** claimed. A dedicated crash-recovery *timing* benchmark is `pending` (decision gate: "partial — reopen timing measured; crash-recovery itself not run"). |
| **Garbage collection / version reclamation** | Exp3 GC | **PENDING (by design)** | GC is not implemented (snapshot safety first); recovery replay includes every retained version. Required: measure GC cadence/cost and prove it never reclaims a version a live snapshot can see. |
| **Update amplification** (versioned update × index count) | Exp1/Exp2 update runs | **PENDING** | No measured write-amplification figure; `results.md` §11 lists `write amplification` as `pending`. |
| **Memory under large records** (RSS vs record size) | Exp1/Exp3 RSS sweep | **PARTIALLY MEASURED** | M3 recorded process `VmRSS` 1,300 KiB → 10,484 KiB (Δ ≈9.2 MiB) across the transactions bench — but not a controlled sweep over record sizes. Required: RSS/alloc-count vs record size and dataset tier. |
| **Projection maintenance overhead** (incremental vs full recompute) | Exp4 | **PENDING** | `results.md` §7 all `pending`; no projection engine exists yet (M4 not started). Required: backfill, one-to-one / one-to-many / large-fan-out / high-update-source incremental updates, and incremental-vs-recompute, at 100k. |
| **High-fan-out update behaviour** | Exp4 + projection-engine §3B | **PENDING** | Unmeasured; design bounds it to decomposable aggregates with spill/abort policy `[ASSUMED]` (Gaps #17). |
| **Projection lag under each sync mode** (ATOMIC/ASYNC/DEFERRED) | Exp4 | **PENDING** | `results.md` §7 lag rows `pending`; the lag-metadata contract (projection-engine §5.3) is specified but unimplemented. |
| **Query-backed field pagination** (keyset vs offset; indexed vs not) | Exp5 | **PENDING** | `results.md` §8 all `pending`. |
| **Shard-per-core scaling / lock contention** | Exp6 + Exp3 concurrency | **PARTIALLY MEASURED** | M3 shows lock-free reader scaling and a single commit critical section on a 2-vCPU guest; a controlled throughput-vs-thread-count scaling sweep is `pending` (`results.md` §9). |
| **Records moved on rebalance** (stable hashing vs `hash % N`) | Exp7 | **PENDING** | `results.md` §10 all `pending`; partitioning model is designed (ADR-007) but no prototype. |
| **Replication feasibility** | Exp8 | **PENDING** | No prototype; Raft-library choice (OpenRaft vs `etcd-io/raft`), log placement and snapshot format open (Gaps #12/#13). |
| **Storage size / write amplification / CPU / alloc-count at scale** | Exp1 resource rows | **PENDING** | Only `storage size 1k redb = 1,589,248 bytes` is measured (`env-phase0-2026-12-16-a`); 1M-tier sizes, write amplification, CPU and allocation counts are `pending` (`results.md` §11). |

**Validation summary.** Of the measurable claims, the **codec cost**, **substrate read/scan/
reopen behaviour (S tier)**, **index write overhead (S tier)**, **WAL/commit durability cost**,
**batching benefit**, **single-node transaction + snapshot-read cost**, and **partial
crash-recovery replay** are **measured**; the remaining **projection**, **query-backed**,
**concurrency-scaling**, **partitioning-rebalancing**, **replication**, **UUIDv7-vs-ObjectId**,
**update-amplification**, and **large-tier/write-amplification** claims **must be documented as
required future experiments** and are treated as `[ASSUMED]` until then. No measured result
upgraded any Provisional ADR: ADR-001 remains provisional (the S-tier results neither contradict
nor newly justify redb beyond the reopen-cost point), and the decision gates in `conclusions.md`
§3 remain the authoritative tracker.

---

## 5. Sources

**ReduntDB internal (primary — authoritative for all ReduntDB claims):**
- `PLAN.md` §3, §3.8, §5, §13, §14.
- `docs/plans/architecture/reduntdb-overview.md` (canonical, ADR index), `data-model.md`,
  `record-format.md`, `storage-engine.md`, `indexing.md`, `transaction-model.md`,
  `projection-engine.md`, `query-execution.md`, `partitioning.md`, `distributed-architecture.md`,
  `replication.md`, `recovery.md`, `rust-architecture.md`, `phase-1-roadmap.md`.
- `docs/plans/decisions/ADR-001` … `ADR-009`.
- `docs/inspirations/{postgresql,mongodb,cockroachdb,scylladb,cassandra,foundationdb,tidb,tikv,
  rocksdb,yugabytedb,materialize,redis,surrealdb,ferretdb,duckdb,singlestore,pinot,clickhouse}.md`,
  `storage-engine-comparison.md`, `feature-analysis-matrix.md`.
- `docs/plans/benchmarks/{methodology,environment,results,conclusions}.md`;
  `docs/plans/experiments/*.md`; `TASKS.md`.

**Official database documentation (external, `[VERIFIED]`):**
- SQLite: [Database File Format](https://www.sqlite.org/fileformat.html) ·
  [Datatypes In SQLite](https://www.sqlite.org/datatype3.html) ·
  [Write-Ahead Logging](https://www.sqlite.org/wal.html) ·
  [WAL-mode File Format](https://www.sqlite.org/walformat.html) ·
  [Pragma statements (`auto_vacuum`/`incremental_vacuum`)](https://www.sqlite.org/pragma.html).
- PostgreSQL: [MVCC](https://www.postgresql.org/docs/current/mvcc.html) ·
  [WAL](https://www.postgresql.org/docs/current/wal.html) ·
  [WAL internals](https://www.postgresql.org/docs/current/wal-internals.html) ·
  [Index types](https://www.postgresql.org/docs/current/indexes-types.html) ·
  [Logical replication](https://www.postgresql.org/docs/current/logical-replication.html) ·
  [Partitioning](https://www.postgresql.org/docs/current/ddl-partitioning.html) ·
  [JSON types](https://www.postgresql.org/docs/current/datatype-json.html) ·
  [Parallel query](https://www.postgresql.org/docs/current/parallel-query.html) ·
  [The Internals of PostgreSQL — H. Suzuki](https://www.interdb.jp/pg/).
- MongoDB: [Manual](https://www.mongodb.com/docs/) ·
  [Transactions](https://www.mongodb.com/docs/manual/core/transactions/) ·
  [Read concern](https://www.mongodb.com/docs/manual/reference/read-concern/) ·
  [Write concern](https://www.mongodb.com/docs/manual/reference/write-concern/) ·
  [Change streams](https://www.mongodb.com/docs/manual/changeStreams/) ·
  [Sharding](https://www.mongodb.com/docs/manual/sharding/) ·
  [Shard keys](https://www.mongodb.com/docs/manual/core/sharding-shard-key/) ·
  [`$merge`](https://www.mongodb.com/docs/manual/reference/operator/aggregation/merge/) ·
  [ObjectId/BSON types](https://www.mongodb.com/docs/manual/reference/bson-types/#objectid) ·
  [Indexes](https://www.mongodb.com/docs/manual/indexes/) ·
  [Query plans](https://www.mongodb.com/docs/manual/core/query-plans/) ·
  [BSON spec](https://bsonspec.org/) · [WiredTiger](https://source.wiredtiger.com/).
- RocksDB: [Project](https://rocksdb.org/) · [Repository (facebook/rocksdb)](https://github.com/facebook/rocksdb) ·
  [rust-rocksdb bindings](https://github.com/rust-rocksdb/rust-rocksdb).
- Substrates: [redb](https://github.com/cberner/redb) · [Fjall](https://github.com/fjall-rs/fjall) ·
  [sled](https://github.com/spacejam/sled).
- Others: [TiDB](https://docs.pingcap.com/tidb/stable) · [Apache Cassandra](https://cassandra.apache.org/doc/) ·
  [Redis](https://redis.io/docs/) · [SurrealDB](https://surrealdb.com/docs) ·
  [FerretDB](https://github.com/FerretDB/FerretDB) · [DuckDB](https://duckdb.org/) ·
  [SingleStore](https://docs.singlestore.com/) · [Apache Pinot](https://docs.pinot.apache.org/) ·
  [ClickHouse](https://clickhouse.com/docs).

**Papers, specifications and specifications-grade references (`[VERIFIED]`):**
- Ongaro & Ousterhout, *In Search of an Understandable Consensus Algorithm* (Raft, USENIX ATC 2014) — https://raft.github.io/
- DeCandia et al., *Dynamo: Amazon's Highly Available Key-value Store* (SOSP 2007) — https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- O'Neil et al., *The Log-Structured Merge-Tree (LSM-Tree)* (1996) — https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Berenson et al., *A Critique of ANSI SQL Isolation Levels* (SIGMOD 1995) — https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- McSherry et al., *Differential Dataflow* (CIDR 2013) — https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Raasveldt & Muehleisen, *DuckDB: an Embeddable Analytical Database* (SIGMOD 2019) — https://dl.acm.org/doi/10.1145/3299869.3320212
- Lakshman & Malik, *Cassandra — A Decentralized Structured Storage System* (LADIS 2009) — https://www.cs.cornell.edu/projects/ladis2009/papers/lakshman-ladis2009.pdf
- Chang et al., *Bigtable* (OSDI 2006) — https://research.google/pubs/pub27898/
- RFC 9562 (UUIDv7); Kung & Robinson, *On Optimistic Methods for Concurrency Control* (TODS 1981); Mohan et al., *ARIES* (TODS 1992); Lehman & Yao, *Concurrent B-Trees* (TODS 1981); Ports & Grittner, *Serializable Snapshot Isolation in PostgreSQL* (VLDB 2012); Zhou et al., *FoundationDB* (SIGMOD 2021); Taft et al., *CockroachDB* (SIGMOD 2020); Peng & Dabek, *Percolator* (OSDI 2010); Corbett et al., *Spanner* (OSDI 2012); Kulkarni et al., *Hybrid Logical Clocks* (2014); Karger et al., *Consistent Hashing* (STOC 1997); Thaler & Ravishankar, *Rendezvous/HRW* (ToN 1998); Kraska et al., *Learned Indexes* (SIGMOD 2018) — cited in the per-system notes' References sections.

**Claims we could not verify from a primary source (recorded as assumptions, not asserted as
fact):**
- The precise **UUIDv7 vs ObjectId-like** storage/index/insert-cost difference for ReduntDB's
  workload — no measurement exists (`A.2` `[Assumed]`).
- Whether ReduntDB's **versioned writes** actually make an LSM substrate preferable to redb at
  scale — untested beyond the 10k tier.
- **Projection incremental-vs-recompute** superiority for any specific relationship shape — Exp4
  not run; treated as a hypothesis throughout.
- **Rendezvous/HRW** records-moved behaviour vs consistent hashing at small node counts — Exp7
  not run.
- **Fjall's larger reopen cost** being structural versus amortizable (single-sample, one host).
- All **absolute** latency/throughput values are host-specific (shared, un-pinnable 2-vCPU
  guest) and valid only for **relative** comparison within the recorded run.
