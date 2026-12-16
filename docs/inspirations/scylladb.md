# ScyllaDB — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0. This document must stay
> consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> ScyllaDB is the primary reference for **efficient multicore use** (`PLAN.md` §3.6 and
> §10.1). Read this together with ADR-008 (concurrency model). The central question:
> *how do you design a database that actually saturates many CPU cores?*

---

## 1. What problem it solves

ScyllaDB is a **high-throughput, low-latency, horizontally-scalable wide-column (NoSQL)
database**, wire- and data-model-compatible with Apache Cassandra, but rewritten to exploit
**modern many-core, NUMA hardware**. The classic problem it addresses is that a
multi-threaded database with shared state and locks **stops scaling as cores increase**
(lock contention, cache-line bouncing, cross-socket memory traffic). ScyllaDB solves it by
eliminating shared mutable state between cores: a **shard-per-core, shared-nothing**
architecture built on the **Seastar** asynchronous framework.

The problem it solves for ReduntDB: **how to structure execution so that adding cores adds
throughput linearly**, which is design principle #13 and ADR-008.

---

## 2. Fundamental data model

- **Wide-column / partition model (CQL).** A table has a **partition key** and optional
  **clustering columns**. All rows sharing a partition key form a **partition**; within a
  partition, rows are stored **sorted by clustering columns**. This is the Cassandra
  data model (Dynamo distribution + Bigtable-style local storage).
- The partition key hashes to a **token**, which places the partition on the **token ring**
  and therefore on a set of replica nodes.
- There are no joins and no cross-partition referential constraints; denormalization is
  expected — conceptually similar to ReduntDB's flat-first stance, though ReduntDB keeps
  separate indexes and projections where ScyllaDB expects the application to denormalize.
- Recent versions add **tablets** (an evolution of vnodes) to make data distribution more
  flexible and rebalancing more efficient.

---

## 3. Physical storage architecture

- **Per-shard LSM-tree.** Each shard owns its data as a **log-structured merge tree**:
  - **Memtable** — the in-memory write buffer for that shard (mutable, plus immutable ones
    awaiting flush).
  - **Commitlog** — the per-shard write-ahead log for durability (writes are appended to
    the commitlog and the memtable; a write is acknowledged after both).
  - **SSTables** — immutable, sorted, on-disk files produced when a memtable is flushed.
  - **Compaction** — background merging of SSTables to bound read amplification and reclaim
    space. Strategies include size-tiered, leveled, incremental, and time-window
    (the latter for TTL/time-series workloads).
- **No shared buffer pool.** Each shard has its **own** memtables, SSTables, caches, and
  commitlog. A key always lives on exactly one shard on each node, so a read/write touches
  one core's memory — no cross-core cache invalidation on the hot path.
- **Tombstones.** Deletes are written as tombstones and physically reclaimed later by
  compaction (relevant because tombstone accumulation is a known ScyllaDB pain point).

---

## 4. Indexing architecture

- **Primary index = partition-by-token lookup.** The partition key's token locates the
  partition; clustering columns order rows within it. This is the fast path.
- **Secondary indexes** exist but are **local to a node/partition** and carry known
  scalability caveats; **materialized views** provide server-side denormalization, and
  newer **global secondary indexes** attempt to extend indexing across the ring.
- There is **no general-purpose relational index planner**; queries must be shaped to the
  partition/clustering key (the deliberate "query-first" design). This is a stark
  contrast to ReduntDB's ADR-004, which treats **sophisticated, independent, plannable
  indexes** as a first-class subsystem.

---

## 5. Transaction guarantees

- **Per-partition atomicity/durability**, and **per-operation tunable consistency** — not
  full ACID across partitions.
- **Lightweight transactions (LWT)** provide compare-and-set (Paxos-based) semantics for a
  single partition's row, at a significant latency cost.
- Newer releases add **limited multi-partition / multi-table transactions** (e.g. via
  tablets and a Paxos/transaction coordinator), but ScyllaDB is fundamentally an
  **AP-leaning** system that trades strong transactional guarantees for availability and
  throughput.
- **Last-write-wins reconciliation** using timestamps is the conflict-resolution rule for
  concurrent writes.

This is precisely the trade-off ReduntDB must *not* copy blindly: ReduntDB wants
**transactional source records** (ADR-005), so it needs more than LWW.

---

## 6. Concurrency model

This is ScyllaDB's defining contribution and the core of ADR-008.

- **Shard-per-core, shared-nothing.** There is exactly **one shard per CPU core**, and a
  shard **never shares mutable data** with another shard. All data, caches, and task state
  belong to one shard.
- **CPU affinity.** Each shard is **pinned to a specific core**; the scheduler never
  migrates a shard's tasks across cores, so hot data stays in that core's cache and NUMA
  locality is preserved.
- **Memory ownership.** Each shard owns its memory allocator/arena; there is no single
  global heap contended across cores. Cross-shard sharing of data is avoided by design.
- **Cooperative single-threaded event loop (Seastar).** Within a shard, execution is a
  single thread running **non-blocking, cooperatively-scheduled tasks**. There are **no
  blocking calls and no per-object locks** inside a shard; instead, work is broken into
  short continuations.
- **Cross-shard communication by message passing.** When a request must touch another
  shard (e.g. a replica on the same node), it is handled by an **asynchronous
  message** to that shard's queue — no shared locks. These queues are **bounded**, giving
  natural backpressure.
- **Batching** is used to amortize syscalls and scheduling overhead.
- **NUMA-aware placement:** shards are placed so that a core accesses its local memory.

---

## 7. Distribution and replication model

- **Token ring / token ranges via consistent hashing.** Nodes own **token ranges**;
  partitions are hashed onto tokens and mapped to their owning replicas. (ScyllaDB uses
  **vnodes**, and increasingly **tablets**, to smooth ownership and speed up topology
  changes.)
- **Leaderless replication.** There is no per-partition leader; any replica can coordinate
  a write. Replication factor determines how many nodes hold each partition, and
  **rack/datacenter-aware placement** decides *which* nodes.
- **Replica coordination via tunable consistency** (see §8). Writes go to all replicas and
  acknowledge once the consistency level's responses are in; **hinted handoff** covers
  temporarily-down replicas.
- **Rebalancing / topology changes** stream data to the nodes that acquire new token
  ranges; streaming and repair move the minimum necessary data, analogous in spirit to
  ReduntDB's "move whole virtual partitions, move the minimum data" (ADR-007).

---

## 8. Consistency model

- **Tunable consistency per operation**: `ONE`, `QUORUM`, `LOCAL_QUORUM`, `ALL`, etc.
  Defaults in practice lean eventual (often QUORUM for reads/writes), so the system is
  **highly available and eventually consistent** rather than strongly consistent.
- **Last-write-wins** by timestamp resolves concurrent updates, so there is **no snapshot
  isolation or serializability** for ordinary operations; LWT provides only single-row
  linearizability at a cost.
- **No global snapshot** of the data; reads are from whatever replicas the chosen
  consistency level contacts.
- Contrast with ReduntDB: ReduntDB wants **explicit, configurable consistency contracts**
  (strong for source writes; tunable/bounded-stale for derived projections) — ScyllaDB's
  tunable model is inspirational for *derived* data but must not be the model for source
  transactions.

---

## 9. Known performance bottlenecks

- **Compaction cost.** LSM compaction consumes CPU and I/O; write amplification and read
  amplification are the price of the LSM design, and the wrong compaction strategy for a
  workload hurts badly.
- **Tombstone accumulation.** Deletes and TTL expiry create tombstones that slow reads
  until compaction reclaims them; heavy delete workloads degrade.
- **Hot partitions / large partitions.** A single hot or oversized partition-key is a
  classic hotspot; the wide-column model cannot split it across shards/nodes easily.
- **LWT/Paxos latency.** Compare-and-set on a single row costs multiple round-trips and is
  much slower than plain writes.
- **Clock skew & LWW.** Last-write-wins depends on comparable timestamps; skew can silently
  drop an update.
- **Secondary index limitations.** Local secondary indexes require scatter-gather across
  nodes; global secondary indexes are harder and newer.

---

## 10. Which concepts ReduntDB should ADOPT (and why)

These are aimed squarely at ADR-008 and multicore efficiency:

- **Shard-per-core, shared-nothing.** One shard per core, owning its own partitions,
  cache, indexes, and task state — the ADR-008 model, explicitly "aimed at the ScyllaDB
  model."
- **CPU affinity / pinning.** Pin each shard to a core; never migrate a shard's hot tasks
  across cores — for cache locality and NUMA awareness.
- **Memory ownership per shard.** Per-shard allocators/arenas; avoid a global contended
  heap; avoid sharing mutable data across shards.
- **Cooperative, synchronous single-threaded local execution.** Within a shard, execute
  storage operations **synchronously** (as ReduntDB's ADR-008 says: "no async task per tiny
  storage op"), with async reserved for the boundaries.
- **Cross-shard message passing with bounded queues.** Communicate between shards by
  messages, never by locks on shared mutable state; keep the queues bounded to provide
  backpressure (matches ADR-008 "bounded cross-shard queues").
- **Batching** to amortize per-operation overhead across a core's work.
- **Token-range / consistent-hashing distribution** as the conceptual ancestor of ReduntDB's
  virtual-partition routing (ADR-007) — but see §11 for the correction ReduntDB makes.
- **LSM write path (commitlog + memtable + SSTable + compaction)** as the fast-write model
  worth drawing on for the storage-engine comparison (ADR-001), while noting its
  write-amplification cost.

## 11. Which concepts ReduntDB should AVOID (and why)

- **Leaderless replication with last-write-wins and tunable eventual consistency as the
  data model.** ReduntDB's source records are transactional (ADR-005) and its distribution
  uses **per-partition Raft groups with a leader** (ADR-007). LWW gives no snapshot
  isolation and can lose updates under clock skew.
- **No real secondary-index planner.** ScyllaDB pushes query-shaping onto the application;
  ReduntDB instead makes **sophisticated, plannable, independent indexes** first-class
  (ADR-004).
- **`hash(key) % node_count`-style direct mapping to physical nodes.** ScyllaDB's token
  ring works but ties distribution to node count and uses vnodes to soften it; ReduntDB
  deliberately decouples routing from node count via **fixed virtual partitions + a
  node-count-independent partition map** (ADR-007) so that adding a node moves the minimum
  data.
- **Unbounded tombstone/compaction behavior.** ReduntDB should design delete/tombstone
  handling and compaction deliberately rather than inheriting ScyllaDB's known tombstone
  and compaction pain.
- **Cooperative scheduling that can be starved by long-running tasks.** Seastar's
  single-threaded event loop requires every task to yield promptly; a long compaction or
  query on a shard blocks that core. ReduntDB should keep per-shard work bounded and
  offload heavy background work carefully.

---

## Implications for ReduntDB

ScyllaDB is the canonical reference for **ADR-008 (concurrency model)**:

- **ADR-008:** adopt shard-per-core, shared-nothing execution; pin shards to cores; give
  each shard ownership of its partitions, cache, and indexes; execute storage locally and
  synchronously; use async only for network/IO/cross-shard coordination; keep cross-shard
  queues bounded.
- **ADR-007 (Partitioning):** ScyllaDB's token ranges are the ancestor of ReduntDB's
  virtual partitions, but ReduntDB **corrects** the node-count coupling with a fixed,
  node-independent virtual-partition map plus ownership epochs/fencing tokens.
- **ADR-001 / storage:** the LSM write path (commitlog + memtable + SSTable + compaction)
  informs the storage-engine comparison; its write-amplification cost is exactly why
  ReduntDB evaluates an LSM (RocksDB/custom) against a B-tree (redb) rather than assuming
  one is best.
- **ADR-005 (Transactions):** ReduntDB keeps transactions; it borrows ScyllaDB's execution
  efficiency, not its leaderless LWW/eventual-consistency semantics.
- **Design principle #13 (multicore efficiency):** the entire reason ScyllaDB is in the
  reference set — its execution model is the template for ReduntDB's.

---

## References

- ScyllaDB documentation — https://docs.scylladb.com/
- ScyllaDB — *Shard-per-Core Architecture* (official technology page) —
  https://www.scylladb.com/product/technology/shard-per-core-architecture/
- Seastar framework (the asynchronous, shared-nothing runtime ScyllaDB is built on) —
  https://seastar.io/
- DeCandia et al., *Dynamo: Amazon's Highly Available Key-value Store*, SOSP 2007 —
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Lakshman & Malik, *Cassandra: A Decentralized Structured Storage System*, LADIS 2009 —
  https://www.cs.cornell.edu/projects/ladis2009/papers/lakshman-ladis2009.pdf
- O'Neil et al., *The Log-Structured Merge-Tree (LSM-Tree)*, 1996 —
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Chang et al., *Bigtable: A Distributed Storage System for Structured Data*, OSDI 2006 —
  https://research.google/pubs/pub27898/
