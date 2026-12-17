# RocksDB — Research Note

> Scope: deep-dive requested by `PLAN.md` §3.8 (and central to ADR-001). This note expands on
> the RocksDB row of `docs/inspirations/storage-engine-comparison.md` (which compares candidate
> durable substrates) without duplicating it, and must stay consistent with
> `docs/plans/architecture/reduntdb-overview.md` (ADR-001..008). RocksDB is **not** a distributed
> system — it is the embedded storage engine that distributed systems (TiKV, CockroachDB,
> YugabyteDB, ScyllaDB's ancestors, Kafka Streams, etc.) build on.

RocksDB is an **embeddable, high-performance, ordered key-value store** built on a
**Log-Structured Merge-tree (LSM-tree)**. It is a C++ library (with community bindings such as
`rust-rocksdb`) that persists byte-string keys to byte-string values with ordered iteration,
and it is heavily tunable for write-heavy and mixed workloads. It provides durability (WAL),
point-in-time **snapshots**, atomic **WriteBatch**es, and (via `TransactionDB`/`OptimisticTransactionDB`)
multi-key transactions.

## 1. What problem it solves

RocksDB solves the problem of a **fast, embeddable, durable ordered KV store optimised for
writes**, that any application or database can link into its process without running a server.
Its engineering focus:

- Absorb random/spiky writes into an in-memory buffer and flush them **sequentially** to disk,
  turning random writes into sequential I/O (the LSM bet).
- Provide ordered iteration and range scans over that structure.
- Expose a large configuration surface so the *same* engine can be tuned for very different
  workloads (point-lookup servers, write-buffering logs, queue-like FIFO storage).
- Be a reliable **building block**: many distributed databases are, at the leaf, "RocksDB + a
  replication/transaction layer".

## 2. Fundamental data model

- An **ordered map of byte-string keys to byte-string values**. There is no schema, no types, no
  secondary index concept in the engine proper.
- Keys are ordered by byte comparison; range/prefix iteration is native.
- **Column families** are the unit of logical grouping: each column family has its **own
  memtable, SSTables, and options** but members of the *same* database instance **share one WAL
  and one atomic commit boundary** (a WriteBatch can span column families atomically). Column
  families are how RocksDB users separate logically distinct keyspaces (e.g. data vs. metadata)
  while retaining atomic cross-namespace writes.
- **Sequence numbers.** Every write receives a monotonically increasing sequence number used for
  snapshot isolation internally.

## 3. Physical storage architecture

```
        writes
          |
   ┌──────┴───────┐        ┌────────────┐
   │  WAL (append) │──────► │  recovery  │
   └──────┬───────┘        └────────────┘
          |
   ┌──────┴───────────────┐
   │   Memtable (skiplist) │  (mutable) ──► Immutable memtable ──► flush
   └───────────────────────┘                                          |
                                                     ┌───────────────┴───────────────┐
                                                     │  L0 SSTables (overlapping)     │
                                                     │  L1..Ln SSTables (non-overlap) │
                                                     └───────────────────────────────┘
      MANIFEST (version-edit log) + CURRENT pointer describe which SSTs are live
```

- **Memtable:** an in-memory **skiplist** (or hash-skiplist / vector) that absorbs writes in
  sorted order. A full memtable becomes **immutable** and is flushed to disk by a background
  thread while a new mutable memtable accepts writes.
- **Write-Ahead Log (WAL):** each write is appended to the WAL (one WAL per database instance,
  shared by column families) before the memtable, so a crash can be recovered by replaying the
  WAL. Durability is configurable (per-write sync vs. group commit vs. no-sync).
- **SSTables (Sorted String Tables):** immutable, sorted, block-based files. A block-based
  table stores data blocks plus an **index block**, one or more **filter blocks** (Bloom), and
  metadata; optionally compressed. Once written, an SST is never modified — updates create new
  SSTs and old ones are dropped.
- **Levels:** SSTs are organised into levels. **L0** holds recently flushed files that may
  **overlap**; **L1..Ln** are **non-overlapping** and sorted, with each level typically ~10×
  larger than the one above. A read consults memtables and then each level, merging versions.
- **MANIFEST:** an append-only **version-edit log** recording which SSTables exist at each level
  and other metadata; the **CURRENT** file points to the live MANIFEST. It is the durable record
  of the LSM's shape, restored at startup.
- **Compaction:** background merges move data down levels, dropping overwritten/deleted
  (tombstoned) versions, keeping read amplification and space amplification bounded.
- **Tombstones:** deletes write tombstones that are physically reclaimed only when compaction
  reaches them.

## 4. Indexing architecture

RocksDB has no "secondary index" in the database sense; indexing is by **key layout** plus
in-file lookup aids.

- **Block index + binary search:** within an SST, a restart/block index locates the data block
  for a key; the block is then searched.
- **Bloom filters:** per-SST **full filters** or **block-based filters** (and the newer **ribbon
  filter**) answer "is this key possibly in this SST?" and skip SSTs that cannot contain it.
- **Prefix extractor / prefix seeks:** by declaring a key prefix, users get **prefix Bloom
  filters** and **prefix iteration**, which accelerate composite/prefix-scan patterns (relevant
  to ReduntDB's composite ordered indexes) by avoiding a full scan inside each file.
- **Partitioned index/filter:** for large files the index and filter can be partitioned so the
  block cache holds the hot part.
- **Secondary indexes are an application/layer concern.** Engines like TiKV or CockroachDB
  encode index entries as ordinary KV pairs and write them in the same transaction as the row.

## 5. Transaction guarantees

- **WriteBatch:** a group of puts/deletes applied **atomically** as a single WAL entry and
  memtable insert — the primitive for atomic multi-key writes.
- **Snapshots:** a point-in-time, read-consistent view pinned to a sequence number; compaction
  will not drop versions still visible to a live snapshot.
- **`TransactionDB` (pessimistic):** row-level locking for multi-key transactions; write
  conflicts block and then fail after a timeout.
- **`OptimisticTransactionDB`:** validate-at-commit semantics; conflicts abort and the caller
  retries (an OCC model akin to FoundationDB/TiKV).
- **Isolation is snapshot isolation-ish**, not full serializability; the engine offers the
  primitives, and the surrounding database is responsible for the exact isolation contract.
- **Durability is configurable** (`WriteOptions.sync`, `disableWAL`, atomic flush), so the
  guarantee depends on configuration and must be stated explicitly.

## 6. Concurrency model

- **Single writer into the memtable** at a time (writes are serialised into the skiplist;
  **group commit** amortises fsync across concurrent threads), while **multiple readers** run
  concurrently against memtables and SSTs.
- **Reads are lock-free for point lookups** and may consult multiple levels plus Bloom filters.
- **Background thread pools** perform flush and compaction; their I/O and CPU use can affect
  foreground latency (hence rate limiting, see §9).
- **Snapshots and iterators** are the concurrency isolation units: an iterator pins a snapshot
  and sees a consistent view for its lifetime.

## 7. Distribution and replication model

- **None.** RocksDB is embedded and single-process; it has no membership, no replication, no
  sharding. Any distributed behaviour is supplied by the layer above (e.g. TiKV's multi-Raft,
  CockroachDB/Yugabyte's ranges, Kafka Streams' changelog topics).
- Its role in ReduntDB's world is therefore **as a local storage substrate**, exactly like redb —
  not as a cluster.

## 8. Consistency model

- Per-snapshot **read consistency**: a snapshot/iterator sees a stable view.
- **Atomicity within a WriteBatch** (and across column families).
- **Durability per configuration** (WAL sync policy).
- Isolation for multi-key transactions depends on `TransactionDB`/`OptimisticTransactionDB` and
  is not stronger than what the surrounding system adds (RocksDB does not provide cross-node or
  serializable guarantees by itself).

## 9. Known performance bottlenecks

- **Write amplification.** A logical byte written to L0 can be rewritten at each subsequent
  level; sustained write-heavy workloads multiply physical writes several-fold.
- **Compaction stalls.** If compaction cannot keep up with flush, L0 fills and writes are
  **stalled** (or slowed via write-rate throttling); compaction also competes for I/O/CPU with
  foreground reads.
- **Read amplification.** A point read may probe memtable + multiple levels; Bloom filters and
  block cache mitigate but do not eliminate this.
- **Space amplification.** Overlapping versions/tombstones held until compaction inflate disk
  usage (worst under universal/FIFO compactions or tombstone-heavy deletes).
- **Bloom false-positive rate & prefix-Bloom tuning.** Mis-sized filters add needless I/O;
  prefix seeks need a correct prefix extractor to help at all.
- **Tombstone accumulation.** Deletes and range deletes linger until compaction.
- **Tuning surface and operational cost.** The large knob count (compaction style, level sizes,
  target file size, cache sizes, rate limits) is power and liability: a misconfiguration
  degrades throughput badly, and tuning must be validated per workload.
- **C++ build/toolchain cost.** Via bindings this means `libclang`/`bindgen`, long builds, and a
  binding crate that must track the C++ release.

## Feature-by-feature analysis

| Mechanism | Verdict | One-line justification |
|-----------|---------|------------------------|
| LSM-tree write path (absorb + sequential flush) | **Adapt** | Structurally suits ReduntDB's versioned, append-like writes (ADR-001/005), but full LSM complexity is a Phase 1 cost to avoid. |
| Memtables + SSTables | **Adapt** | The memtable→immutable→SST pipeline is the write-optimised model to keep in reserve behind the `StorageEngine` trait. |
| Leveled / tiered (universal) / FIFO compaction | **Adapt** | Understand the space-vs-read-vs-write trade-off per strategy; choose per workload, don't hard-code one. |
| Column families | **Adapt** | Useful for grouping logically distinct keyspaces under one atomic commit (e.g. records vs. projection state) — but ReduntDB groups at the logical layer, not by engine feature. |
| Block cache | **Adopt** | Caching hot uncompressed blocks for ordered-index random reads is directly relevant to ADR-004 ordered lookups. |
| Bloom filters (full/block/ribbon) + prefix Bloom | **Adopt** | Cheap negative lookups to skip SSTs/blocks; complements ordered indexes on low-selectivity equality/prefix predicates. |
| Prefix seeks / prefix extractor | **Adopt** | Bounded prefix iteration is exactly ADR-004's composite prefix scan; needs an explicit prefix contract. |
| Iterators (merging, snapshot-pinned) | **Adopt** | A first-class ordered iterator over a snapshot is required by ADR-004 and ADR-001's trait. |
| Snapshots (point-in-time) | **Adopt** | Matches ADR-005's `CommitTs`-pinned snapshot reads; Engine-supplied snapshots reduce reimplementation. |
| `TransactionDB` (pessimistic) / optimistic transactions | **Adapt** | Learn from both OCC and locking, but ReduntDB's default is OCC+snapshot isolation (ADR-005), deferring blocking/pessimistic paths. |
| Write amplification | **Avoid** (bound it) | Must be measured (§7.3/§12), not ignored; keep the substrate swappable (ADR-001). |
| WriteBatch | **Adopt** | Atomic grouped writes are the natural fit for committing record + index + projection deltas together (ADR-004/006). |
| WAL + MANIFEST recovery | **Adopt** | Length/CRC-framed WAL and a metadata log are the recovery pattern ADR-005 mirrors. |
| Universal vs. level compaction | **Adapt** | Choose per workload; understand that universal reduces write amp on overwrite-heavy data at the cost of space/read amp. |
| Rate limiting (compaction/flush I/O throttle) | **Adopt** | Protects foreground latency from background compaction — a lesson for ReduntDB's background projection/compaction work. |

## Implications for ReduntDB

- **ADR-001 (storage engine):** RocksDB is an **evaluated alternative**, not the Phase 1 choice —
  its C++ toolchain, large tuning surface, higher write amplification, and continuous compaction
  are the operational costs Phase 0 deliberately avoids. But its LSM write path remains the model
  to swap in behind the `StorageEngine` trait if measurements show redb's B-tree write path caps
  throughput on versioned writes.
- **ADR-003 (record format):** RocksDB stores opaque byte strings; the compact binary record
  encoding sits above it, so no engine type leaks upward (ADR-001 "no substrate type may leak
  upward").
- **ADR-004 (indexing):** Adopt **block cache + Bloom filters + prefix seeks** as the read-side
  toolbox for `HashIndex`/`OrderedIndex`, and **WriteBatch** semantics for atomic index
  maintenance at commit time.
- **ADR-005 (transactions):** Adopt **snapshots** and the **WAL + MANIFEST** recovery shape;
  mirror the OCC model but state the isolation contract explicitly (guarantee-ledger rule).
- **ADR-006 (projections) / ADR-008 (execution):** Adopt **rate limiting / throttled background
  work** so projection maintenance and compaction never starve the foreground write path.
- **Operational stance:** treat the tuning surface as the reason to *not* adopt RocksDB for
  Phase 1 while keeping it available ("low operational complexity", overview §1.2).

## References

- RocksDB project and documentation (wiki: memtable, SST files, compaction, Bloom filters,
  column families, transactions, WAL/MANIFEST). https://github.com/facebook/rocksdb and https://rocksdb.org/
- `rust-rocksdb` — Rust bindings for RocksDB. https://github.com/rust-rocksdb/rust-rocksdb
- Chang, F. et al. *Bigtable: A Distributed Storage System for Structured Data.* OSDI 2006.
  https://research.google/pubs/pub27898/
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* Acta Informatica, 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Bender, M. et al. Bloom filter / filter-design literature (e.g. *Don't Thrash: How to Cache
  Your SSD*, and the RocksDB ribbon filter design discussion).
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- ReduntDB `docs/inspirations/storage-engine-comparison.md` §3–§5 and `docs/plans/decisions/ADR-001-storage-engine.md`.
