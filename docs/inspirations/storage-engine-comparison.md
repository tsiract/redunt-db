# Storage Engine Comparison — Candidate Durable Substrates for ReduntDB

> Decision-support document for **ADR-001** in `docs/plans/architecture/reduntdb-overview.md`.
> It compares candidate durable key-value substrates for ReduntDB and does **not** invent
> benchmark numbers. Where a comparison has not yet been measured, that is stated
> explicitly. Performance cells below describe *structural* expectations from engine
> design, not measured results; measurement is Phase 0 §12 work.

## 1. Context and selection criteria

ReduntDB needs a durable, ordered key-value substrate behind a pluggable `StorageEngine`
trait (ADR-001). The logical record model (ADR-003) and the `IndexKey` contract (ADR-004)
are deliberately **independent of the physical substrate**, so any ordered KV engine is a
candidate in principle. The criteria that matter most to ReduntDB, in priority order:

1. **Low operational complexity** (canonical §1.2) — the substrate must be easy to run,
   back up, and reason about.
2. **ACID transactions + MVCC** — compatible with ADR-005 (snapshot isolation via MVCC).
3. **Rust/build simplicity** — ADR-001 rationale favors no C++ toolchain.
4. **Good enough write and read throughput** for Phase 1 validation, without making it
   impossible to swap in an LSM engine later if writes dominate.
5. **Correctness over benchmark numbers** — never claim guarantees the engine does not
   provide (ADR-005 guarantee-documentation rule).

## 2. Candidates

- **RocksDB** (via `rust-rocksdb` bindings) — industry-standard embedded LSM engine (C++).
- **redb** — pure-Rust embedded ACID KV store with a copy-on-write B-tree.
- **Fjall** — pure-Rust embedded LSM-tree storage engine.
- **sled** — pure-Rust embedded, log-structured/copy-on-write B-tree style store.
- **Custom LSM tree** — build our own LSM (maximum control, high cost).
- **Custom B-tree** — build our own B-tree/B+tree (maximum control, high cost).

## 3. Comparison — engine fundamentals

| Property | RocksDB | redb | Fjall | sled | Custom LSM | Custom B-tree |
|----------|---------|------|-------|------|------------|---------------|
| Language | C++ (+ Rust bindings) | Pure Rust | Pure Rust | Pure Rust | Rust | Rust |
| Core data structure | LSM-tree | Copy-on-write B-tree | LSM-tree (leveled) | Log-structured / COW B-tree | LSM-tree | B-tree / B+tree |
| Ordered key iteration | Yes | Yes | Yes | Yes | Yes | Yes |
| On-disk layout | SSTables + WAL + manifest | Single-file, paged | SSTables + WAL | Log blocks + one file | SSTables + WAL | Paged file + WAL |
| ACID transactions | Yes (`TransactionDB`/optimistic) | Yes (single-writer, ACID) | Optimistic (engine-dependent) | Yes (cross-tree) | Must build | Must build |
| MVCC / snapshots | Snapshots (point-in-time) | MVCC snapshot reads | Snapshot reads | Snapshot reads | Must build | Must build |
| Concurrency | Multi-writer with locks / optimistic | Single writer + many readers | Single writer (per keyspace) | Single writer | Must design | Must design |
| License | Apache-2.0 / GPLv2 (dual) | MIT / Apache-2.0 | MIT / Apache-2.0 | MIT / Apache-2.0 | Internal | Internal |
| Maintenance | Very active (Meta); bindings community-run | Active, focused (primary author) | Active | Extended beta; verify stability | Internal burden | Internal burden |
| C++ toolchain needed | Yes (long builds, bindgen/libclang) | No | No | No | No | No |

> Licenses and maintenance status are as commonly published; **re-verify the `LICENSE`
> file and recent commit activity of each repository before adoption.** For RocksDB bindings
> in particular, confirm the binding crate tracks the C++ release you intend to build.

## 4. Comparison — performance and operations

The cells below are **structural expectations**, not measurements. Actual throughput,
latency, and write amplification for ReduntDB's workload must be produced by the Phase 0
§12 benchmark suite; none is quoted here.

| Dimension | RocksDB | redb | Fjall | sled | Custom LSM | Custom B-tree |
|-----------|---------|------|-------|------|------------|---------------|
| Read throughput | Very high | High | High | Moderate | Depends | High |
| Write throughput | Very high (batched/LSM) | Moderate (B-tree) | High | Moderate | Potentially highest | Moderate |
| Random reads | Good (block cache + bloom filters) | Good | Good | Moderate | Depends | Good |
| Sequential writes | Excellent (append-only LSM) | Good (COW appends new pages) | Excellent | Good | Excellent | Good |
| Range scans | Very good (sorted SSTables + iterators) | Very good (B-tree in order) | Very good | Moderate | Good | Very good |
| Compaction | Continuous LSM compaction | No separate compaction | Continuous LSM compaction | Log/copy compaction | Must build | None (COW reclaim) |
| Write amplification | Higher (LSM levels) | Moderate (COW pages) | Higher | Moderate | Controllable but risky | Moderate |
| Memory consumption | High, tunable (block cache, memtables) | Low/moderate (page cache) | Moderate (tunable) | Moderate | Depends | Low/moderate |
| Crash recovery | WAL + manifest (mature) | WAL + committed root (mature) | WAL replay (mature) | WAL replay (verify) | Must build | Must build |
| Snapshot support | Yes (point-in-time) | Yes (MVCC snapshot reads) | Yes (snapshot reads) | Yes | Must build | Must build |
| Iterator performance | Mature, feature-rich | Good ordered iterator | Good ordered iterator | Adequate | Must build | Must build |
| Transaction support | Full (locking + optimistic) | Full ACID (single writer) | Optimistic | Cross-tree ACID | Must build | Must build |
| Operational complexity | High (many knobs, compaction tuning) | Low (few knobs) | Low/moderate | Low (but stability caveat) | Very high | High |
| Rust/C++ build complexity | High (C++ toolchain, slow builds) | Very low | Very low | Very low | N/A (but high eng. cost) | N/A (high eng. cost) |

### 4.1 Reading the table

- **LSM engines (RocksDB, Fjall, custom LSM)** win on write-heavy workloads because writes
  go to a memtable and are flushed sequentially, but pay in **write amplification**,
  **compaction CPU/IO**, and tuning effort. RocksDB is the most mature and most tunable,
  at the highest operational and build cost.
- **B-tree engines (redb, custom B-tree)** pay more per in-place logical update but avoid a
  background compaction daemon, giving far simpler operations and predictable recovery.
  Copy-on-write B-trees (redb, sled) additionally give clean consistent snapshots.
- **Reality check for ReduntDB:** ReduntDB's record writes are *versioned* (new record
  version + WAL + index updates, ADR-005). In that model the substrate is often
  **write-dominated** and **append-like**, which plays to LSM strengths. This is precisely
  why RocksDB and a custom LSM remain on the table as alternatives to redb.

## 5. Recommendation (matches ADR-001)

**Phase 1 durable single-node substrate = redb, behind a `StorageEngine` trait.**
RocksDB and a custom LSM tree are **evaluated alternatives**, not chosen for Phase 1.

Rationale:

1. **Pure Rust → no C++ toolchain**, easy cross-compilation, trivial CI and builds. This is
   the top-line ADR-001 rationale and materially lowers operational and developer cost.
2. **Real ACID transactions and MVCC**, compatible with the snapshot-isolation target of
   ADR-005 — we can build on the engine's snapshot semantics rather than reimplementing them.
3. **Low operational complexity** — no compaction daemon to tune, a single file to back up,
   predictable recovery. This aligns with canonical §1.2.
4. **Ordered KV with a clean iterator** — sufficient for the ordered-index and range-scan
   requirements of ADR-004.

**Trade-offs explicitly accepted:**

- The B-tree **write path is less write-optimized than an LSM**. If ReduntDB's versioned
  write amplification proves too high on redb, the `StorageEngine` trait must allow swapping
  to RocksDB or an LSM engine without changing the logical record/index layers (ADR-003/004).
- redb has a **smaller maintainer base** than RocksDB; the trait boundary is also a
  **risk-management boundary** against engine maintenance changes.
- redb's transaction concurrency model (single writer) is a constraint we must respect while
  the ADR-008 shard-per-core model assigns writers per shard.

**Why not RocksDB for Phase 1 (but keep it as an alternative):** best-in-class write
throughput for the right workload, but the C++ build dependency, tuning surface, write
amplification, and compaction operations are exactly the costs Phase 0 wants to avoid while
the logical model is still unvalidated.

**Why not a custom LSM / custom B-tree for Phase 1:** `PLAN.md` §14 forbids writing a custom
LSM "without comparing existing implementations." We are comparing them (this document).
A custom engine is **deferred** until measured evidence shows existing engines cannot meet a
specific, quantified requirement. It offers maximum control at very high engineering and
maintenance cost, and it is the easiest way to build a subtly incorrect storage layer.

## 6. Additional systems — architectural lessons and relevance

`PLAN.md` §3.8 asks about the systems below. These are **not** candidate substrates for
ReduntDB; they are sources of architectural lessons. Relevance is judged against ReduntDB's
flat-first model, ADR-006 projections, ADR-007 partitioning, and ADR-008 execution.

| System | Architectural lesson | Relevance to ReduntDB |
|--------|----------------------|-----------------------|
| **TiDB** | Separate a stateless SQL/compute layer from a stateful KV storage layer. | Moderate. Confirms SQL-like filtering/aggregation can be a layer over KV; ReduntDB keeps compute *in-process* (ADR-008) instead of over the network. |
| **Apache Cassandra** | Masterless ring with consistent hashing, per-column-family replication, and **tunable consistency**. | High for ADR-007. Tunable consistency and gossip-style membership inform ReduntDB's configurable-consistency story; avoid Cassandra's weak transactions. |
| **Redis** | In-memory-first with rich data-structure commands; latency-first design. | Moderate. Reinforces "fast indexed reads" and in-memory index/cache ideas; **not** a durable substrate and offers limited transaction semantics. |
| **SurrealDB** | Multi-model document/graph DB with **record IDs and record links** over a KV foundation, plus a built-in query language. | Moderate/high. Conceptually closest to ReduntDB's flat records + identifiers; shows "links as values, not foreign keys." Its graph model is out of scope. |
| **FerretDB** | A MongoDB-wire-compatible **protocol layer** over PostgreSQL (a compatibility proxy). | Low. Lesson is about abstraction/protocol layering and adoption strategy, not storage or transactions. |
| **DuckDB** | Embedded, in-process, **columnar, vectorized OLAP** engine. | Moderate. Relevant to analytic/aggregation and columnar projection representations (ADR-006 computed fields); not an OLTP substrate. |
| **SingleStore** | Combine **rowstore and columnstore** in one engine to serve HTAP workloads. | Moderate. Supports the idea of two physical representations for the same logical data — similar in spirit to source records vs. physical projections. |
| **Apache Pinot** | Real-time **OLAP** over immutable, columnar **segments** for aggregation-heavy serving. | Moderate. Informs large aggregation/scan projections; immutable segments conflict with ReduntDB's transactional source records. |
| **ClickHouse** | Columnar **MergeTree** storage with vectorized execution for extreme aggregation throughput. | Moderate. Relevant to computed/analytic projection storage; strictly OLAP and not suitable for ReduntDB's source-record transactions. |

**Cross-cutting lesson:** the analytical systems (DuckDB, ClickHouse, Pinot, SingleStore)
all separate a **columnar read representation** from the write path. ReduntDB's physical
projections (ADR-006) are the same idea in a transactional database: the authoritative
records are the write model, and projections are maintained read models with an explicit
consistency contract. ReduntDB should borrow the *representation* idea while keeping the
incremental, change-event-driven maintenance of Materialize-style systems (see
`docs/inspirations/materialize.md` if present) — never full recomputation.

## Implications for ReduntDB

- **ADR-001 (storage engine):** Adopt redb as the Phase 1 substrate; keep the `StorageEngine`
  trait as the swap boundary so RocksDB or a custom LSM can replace it if measurements
  justify it. Do not adopt RocksDB or a custom engine for Phase 1.
- **ADR-003 (record format):** The substrate is an ordered KV store of opaque byte strings;
  the compact binary record encoding sits *above* it, so the choice of engine does not leak
  into the record model.
- **ADR-004 (indexing):** redb's ordered iteration is sufficient for `HashIndex` and
  `OrderedIndex`; index entries are ordered KV pairs maintained at commit time.
- **ADR-005 (transactions):** redb supplies ACID transactions and MVCC snapshots that
  ReduntDB's `CommitTs`-tagged version chains (ADR-005) build on; the guarantee-documentation
  rule still applies — state exactly what the substrate and ReduntDB each guarantee.
- **ADR-006 (projections):** ReduntDB's own storage layer; engine choice affects only the
  cost of materializing projection records, not the projection model.
- **ADR-007/008 (partitioning/execution):** The single-writer-per-shard constraint of a
  B-tree substrate fits the shard-per-core model (ADR-008), and per-partition ownership
  (ADR-007) maps cleanly onto per-shard `StorageEngine` instances.

## References

- RocksDB — source repository and documentation. https://github.com/facebook/rocksdb
  and https://rocksdb.org/
- rust-rocksdb — Rust bindings for RocksDB. https://github.com/rust-rocksdb/rust-rocksdb
- redb — pure-Rust embedded key-value store. https://github.com/cberner/redb
- Fjall — pure-Rust LSM-based embeddable key-value store. https://github.com/fjall-rs/fjall
- sled — embedded Rust database. https://github.com/spacejam/sled
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- DeCandia, G. et al. *Dynamo: Amazon's Highly Available Key-value Store.* SOSP 2007.
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- TiDB documentation. https://docs.pingcap.com/tidb/stable
- Apache Cassandra documentation. https://cassandra.apache.org/doc/
- Lakshman, A., Malik, P. *Cassandra — A Decentralized Structured Storage System.*
  LADIS 2009. https://www.cs.cornell.edu/projects/ladis2009/papers/lakshman-ladis2009.pdf
- Redis documentation. https://redis.io/docs/
- SurrealDB documentation. https://surrealdb.com/docs
- FerretDB — MongoDB-compatible proxy. https://github.com/FerretDB/FerretDB
- DuckDB — in-process analytical database. https://duckdb.org/
- SingleStore documentation. https://docs.singlestore.com/
- Apache Pinot documentation. https://docs.pinot.apache.org/
- ClickHouse documentation (MergeTree). https://clickhouse.com/docs
- Raasveldt, M., Muehleisen, H. *DuckDB: an Embeddable Analytical Database.* SIGMOD 2019.
  https://dl.acm.org/doi/10.1145/3299869.3320212
