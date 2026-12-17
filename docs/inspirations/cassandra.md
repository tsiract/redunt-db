# Apache Cassandra — Research Deep-Dive

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8 (Apache
> Cassandra). This document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> Cassandra is the **canonical leaderless, wide-column, AP system**: Dynamo's distribution
> (consistent hashing, gossip, hinted handoff) combined with Bigtable's local storage model
> (partition + memtable + SSTable). Read this together with
> [`scylladb.md`](./scylladb.md): ScyllaDB is a re-implementation of the same data model
> and wire protocol on a shard-per-core C++ runtime, so the data-model and distribution
> analysis here applies to both, while the concurrency analysis differs.

---

## 1. What problem it solves

Cassandra targets **write-heavy, always-on, geographically distributed workloads** where
downtime and write unavailability are unacceptable and where a single relational primary
cannot absorb the ingest rate or survive a datacenter loss. Its design goals are:

- **High write throughput** by making every write an append (commitlog + memtable).
- **Linear-ish horizontal scale** by sharding the keyspace over a peer-to-peer ring of
  identical nodes — no master, no single write coordinator.
- **No single point of failure**: any node can coordinate any request, and any replica can
  serve a read.
- **Multi-datacenter replication** as a first-class concept.

The trade it makes is explicit: it gives up *multi-row transactionality* and *strong
cross-partition consistency* in exchange for availability and partition tolerance — a
deliberate, textbook **AP** (Dynamo-style) choice. This is precisely the trade-off
ReduntDB must NOT copy for source records (ADR-005), though parts of the model are useful
for **derived** data.

---

## 2. Fundamental data model

- **Keyspace → table → partition.** A table is declared with a **partition key** and
  optional **clustering columns**. All rows sharing a partition key form a **partition**;
  rows within a partition are **physically ordered by the clustering columns**.
- **Wide rows / sparse columns.** A row is a sorted map of column name → (value, timestamp).
  Differently-shaped rows may coexist; missing columns simply do not exist. This is the
  "wide-column" model inherited from Bigtable.
- **No joins, no cross-partition foreign keys, no enforced referential integrity.**
  Denormalization is not an optimization but the intended design: the same data is written
  into multiple query-shaped tables ("query-first design"), and the application keeps them
  in sync.
- **Cell-level timestamps.** Every column value is stamped with a client- or
  coordinator-supplied timestamp; reconciliation is **last-write-wins per cell** at that
  granularity.
- **TimeUUID** column types give roughly time-ordered clustering keys, conceptually similar
  to ReduntDB's time-sortable `UUIDv7` ID (ADR-002), but ReduntDB's ID is a global record
  identity while a `timeuuid` here is just an ordering-friendly value.

---

## 3. Physical storage architecture

Cassandra's local engine is an **LSM-tree** per node (the same fundamental design ScyllaDB
per-shard engine reimplements):

| Component | Role |
|-----------|------|
| **Commitlog** | Append-only, per-node write-ahead log. A write is durable once it is in the commitlog (and memory). Replayed on crash. |
| **Memtable** | In-memory, sorted write buffer (plus immutable memtables awaiting flush). |
| **SSTable** | Immutable, sorted, on-disk file produced by flushing a memtable. |
| **Compaction** | Background process merging SSTables to bound read amplification and reclaim tombstones. |

- **SSTable internals.** A partitioned SSTable holds a **partition index**, a **partition
  summary** (sparse sampling of the index), a **Bloom filter** for fast partition-key
  existence tests, per-partition row indexes, and compressed data blocks.
- **Tombstones.** Deletes and TTL expiry are recorded as **tombstones**, not immediate
  removals. Space and read cost are only reclaimed once compaction passes the tombstone.
- **GC grace period.** `gc_grace_seconds` (default ten days) must exceed the maximum time a
  replica may be offline before repair; if a down replica returns *after* the tombstone has
  been purged, the deleted data can be **resurrected** by read repair — a well-known
  Cassandra failure mode.
- **Caches.** Key cache (partition index location), row cache (optional, risky), and page
  cache. These are node-wide and shared across all partitions on the node (unlike ScyllaDB,
  which shards them).

---

## 4. Indexing architecture

- **Primary index = partition-by-token.** The token of the partition key locates the
  partition; clustering columns order rows inside it. This is the only fully-supported,
  scalable access path — queries must be shaped to it.
- **Partition index + Bloom filter** make the primary lookup fast within a node.
- **Secondary indexes are local** to each node and maintained as hidden local tables keyed
  by (indexed value → partition key). A secondary-index query must **scatter-gather** to
  every node and merge results, which does not scale and is famously discouraged for
  high-cardinality columns. **SASI** and **storage-attached** indexes are variants with
  their own limitations.
- **Materialized views** provide server-side denormalization: a view is another table kept
  in sync with the base, built around the *same* partition, so it inherits the same local-
  index and repair constraints.
- **No general index planner.** The application, not the database, chooses the physical
  layout. This is the fundamental contrast with ReduntDB's ADR-004, where sophisticated,
  independent, plannable indexes are a first-class subsystem.

---

## 5. Transaction guarantees

- **No multi-row / multi-partition ACID transactions** in the ordinary path. A single
  write is atomic at the row/partition level on each replica.
- **Batches** only give atomicity when all statements touch **one partition key**; a
  multi-partition logged batch is atomic in the sense of "all-or-nothing eventually", but
  it can still be partly visible and it is far more expensive — it is *not* a substitute
  for transactions.
- **Lightweight transactions (LWT)** provide single-partition **compare-and-set**
  (`IF NOT EXISTS`, `IF value = ...`) using a **Paxos** round (a ballot against the
  partition's replicas). LWT gives **linearizable single-row** semantics, at the cost of
  **four round-trips** and serialization on that partition — orders of magnitude slower
  than a plain write and a known throughput killer.
- **Reconciliation is last-write-wins by timestamp.** There is no snapshot isolation or
  serializability for ordinary operations; concurrent writes resolve by the larger cell
  timestamp, and clock skew can silently drop an update.

This is exactly the model ADR-005 rejects for **source records**; ReduntDB wants MVCC
snapshot isolation and a WAL, not LWW + optional Paxos per row.

---

## 6. Concurrency model

- **Shared-everything within a node.** Memory (memtables, caches) is shared across all
  partitions on the node; concurrency is managed with locks and concurrent data structures,
  not shard ownership.
- **Partition-level serialization for LWT.** A Paxos round serializes on the partition
  being modified.
- **Reads do not block writes** in the ordinary path (no locks on the read path), because
  the LSM structure and cell timestamps tolerate concurrent versions.
- **Java/JVM runtime.** Cassandra runs on the JVM, so GC pauses, heap sizing, and JIT
  warm-up are part of its operational profile — one reason ScyllaDB's native runtime exists.
- Contrast with ADR-008: ReduntDB is **shard-per-core, shared-nothing, synchronous local
  execution**, deliberately avoiding a shared mutable buffered-node design.

---

## 7. Distribution and replication model

- **Peer-to-peer ring, no master.** Nodes are identical; any node can act as the
  **coordinator** for a request and fan out to the replicas.
- **Token ring via consistent hashing.** A partition key hashes to a **token**; the token
  space is divided among nodes. **Virtual nodes (vnodes)** give each node many small token
  ranges, which smooths ownership and speeds rebalancing/topology change. ReduntDB's fixed
  **virtual partitions** (ADR-007) descend from this idea.
- **Replication strategy.** `SimpleStrategy` or (for multi-DC) `NetworkTopologyStrategy`
  place replicas on the next N distinct nodes clockwise on the ring, using a **snitch** for
  rack/datacenter awareness.
- **Write path.** The coordinator sends the write to all replicas for the partition;
  consistency level determines how many acknowledge before the client is unblocked. Writes
  are (optionally) sent to all replicas and made consistent later even if some are down.
- **Hinted handoff.** If a replica is down, the coordinator stores a **hint** and replays it
  when the replica returns — the availability mechanism that lets `ONE`/`QUORUM` writes
  succeed despite failures.
- **Read repair.** On a read, the coordinator compares replicas and repairs divergent ones
  (variants: blocking or background) opportunistically.
- **Anti-entropy repair.** The reliable mechanism: **Merkle trees** over token ranges are
  exchanged to find divergent ranges, then only the differing rows are streamed. Repair is
  operationally heavy and must run within `gc_grace_seconds`.
- **Gossip.** Nodes gossip membership and load/topology state; there is **no central
  placement service**.

---

## 8. Consistency model

- **Tunable per operation.** Consistency levels `ONE`, `QUORUM`, `LOCAL_QUORUM`, `EACH_QUORUM`,
  `ALL`, etc. For any keyspace with replication factor `RF`, a write of level `W` and read
  of level `R` give strong **read-your-writes on that key** when `R + W > RF`.
- **Default posture is eventual.** `ONE`/`LOCAL_ONE` are fast and eventually consistent;
  `QUORUM` is the common compromise. **No global snapshot** exists: a read sees whatever the
  contacted replicas hold, repaired lazily.
- **LWW reconciliation** means "latest timestamp wins", so reordering, clock skew, or a
  delayed repair can change visible state. There is no serializability.
- **LWT** is the only strongly consistent single-key primitive, and it is expensive.
- **Projection-relevant lesson:** a *tunable, explicitly-chosen* consistency level with a
  documented contract is a healthy pattern for **derived** data (ADR-006) — but it must not
  govern **source** transactions.

---

## 9. Known performance bottlenecks

- **Compaction cost.** Background compaction consumes CPU and I/O; wrong strategy for the
  workload (size-tiered vs leveled vs time-window) causes write or read amplification.
- **Tombstone accumulation.** Heavy delete/TTL workloads create tombstones that slow reads
  and can resurrect data via GC-grace interaction.
- **Large / hot partitions.** A single hot partition key (or an oversized wide partition)
  cannot be split across nodes and becomes a hotspot; the wide-column model caps
  intra-partition scaling.
- **Secondary index scatter-gather.** Local secondary indexes fan out to every node.
- **LWT/Paxos latency.** Compare-and-set costs multiple round trips and serializes on the
  partition.
- **Clock skew under LWW.** Non-monotonic timestamps silently drop updates.
- **JVM GC pauses.** Latency tail risk inherent to the runtime.
- **Repair operational cost.** Anti-entropy repair is bandwidth- and time-expensive at scale.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **Token-ring / consistent-hashing distribution as the conceptual ancestor of virtual
  partitions (ADR-007).** The idea that logical data maps to an abstract token/partition
  space (not directly to nodes) is exactly ReduntDB's VP model.
- **Vnodes → fixed virtual partitions.** Many small, node-independent ranges smooth
  ownership and minimize data moved during topology change. ReduntDB's fixed VP count with
  a node-count-independent partition map is the corrected form.
- **Tunable consistency as a *user-facing contract for derived data* (ADR-006).** The
  `R + W > RF` framing is a good mental model for expressing "how fresh must this
  projection be, and what must be guaranteed".
- **Anti-entropy / Merkle-tree reconciliation as inspiration for projection catch-up.**
  The general "find divergence cheaply, stream only the difference" idea echoes ReduntDB's
  **incremental synchronization** principle (#8) for projections.
- **Hinted handoff as a durability-of-forwarding pattern.** Deferring a failed delivery and
  replaying it later is the same shape as `SYNC ASYNC`/`SYNC DEFERRED` projection
  maintenance with lag tracking (ADR-006).
- **LSM write path (commitlog + memtable + SSTable + compaction)** as a fast-write
  reference for the ADR-001 storage-engine comparison.
- **Partition + clustering ordering.** Ordered storage within a partition key is a clean
  physical layout ReduntDB can mirror for range/prefix scans (ADR-004).
- **Read repair / repair-on-read as an opportunistic correctness repair.** A useful pattern
  for eventually-consistent derived structures, not for source records.

## 11. Concepts ReduntDB should AVOID (and why)

- **Leaderless LWW + tunable eventual consistency as the model for source data.** ReduntDB
  source records are transactional (ADR-005) and distributed via **per-partition Raft
  groups with a leader** (ADR-007); LWW loses updates under skew and gives no snapshot
  isolation.
- **LWT/Paxos per row as the only strong primitive.** ReduntDB keeps its fast path as a
  colocated single-partition transaction under MVCC (ADR-005), not a Paxos round per write.
- **No real secondary-index planner.** Pushing query-shaping onto the application is the
  opposite of ADR-004; ReduntDB treats indexes as independent, plannable first-class objects.
- **Denormalization-as-the-design.** ReduntDB keeps the flat-first stance but replaces
  application-maintained duplicate tables with **first-class physical projections** (ADR-006).
- **GC-grace / tombstone resurrection semantics.** ReduntDB must define delete/tombstone
  handling and compaction deliberately rather than inherit a window in which deletes can
  silently reappear.
- **Node-count-coupled routing.** Token ownership tied to the ring's node set is what
  ADR-007's fixed VP count + epochs deliberately avoids.
- **Shared mutable node memory (and JVM GC).** ReduntDB is shard-per-core shared-nothing
  (ADR-008) on a native Rust runtime with predictable allocation.

---

## Feature-by-feature analysis

| Cassandra mechanism | Verdict | One-line justification |
|---------------------|---------|------------------------|
| Wide-column model (partition key + clustering columns) | **Adapt** | Ordering within a partition is a useful physical layout, but ReduntDB records stay flat with separate indexes (ADR-003/004). |
| Partitioned row store (rows sorted by clustering key) | **Adapt** | Good for prefix/range scans; ReduntDB expresses this through ordered indexes rather than embedding order in the record. |
| Token ring + virtual nodes | **Adopt (adapted)** | Ancestor of ADR-007 virtual partitions; ReduntDB corrects node-count coupling with a fixed VP count and epochs. |
| Tunable consistency (ONE / QUORUM / ALL) | **Adapt** | Excellent contract for **derived** data (ADR-006); must not govern transactional source writes (ADR-005). |
| Hinted handoff | **Adapt** | Defer-and-replay is the shape of ASYNC/DEFERRED projection maintenance with lag tracking. |
| Read repair | **Adapt** | Opportunistic divergence repair is useful for derived structures, never for authoritative records. |
| Anti-entropy / Merkle reconciliation | **Adopt (concept)** | "Find divergence, stream only the delta" matches ReduntDB's incremental-sync principle for projections. |
| LWT (Paxos) single-partition CAS | **Avoid** | Four-round-trip per-row serialization is the wrong fast path; ReduntDB uses MVCC snapshot transactions. |
| Commitlog + memtable + SSTable + compaction | **Adapt** | A strong fast-write reference for ADR-001, but its write-amplification/compaction cost is weighed against redb. |
| Local secondary indexes (scatter-gather) | **Avoid** | Non-scaling access path; ADR-004 wants plannable, independent indexes. |
| No joins / no referential integrity | **Adopt (philosophically)** | Matches ReduntDB's flat-first stance, though ReduntDB still supports SQL-like filtering and projections. |
| Denormalization-as-design | **Avoid** | Replaced by first-class, lineage-tracked physical projections (ADR-006) instead of app-maintained duplicates. |
| Tombstones + GC grace period | **Avoid** | The resurrection window and unbounded tombstone cost must be designed out, not inherited. |
| Last-write-wins cell reconciliation | **Avoid** | Loses updates under clock skew; ReduntDB uses commit-ordered MVCC (ADR-005). |
| Gossip membership, masterless ring | **Adapt** | Decentralized membership is nice for availability, but ReduntDB separates a control plane from a leader-based data plane (ADR-007). |

---

## Implications for ReduntDB

- **ADR-007 (Partitioning):** Cassandra's token ring + vnodes is the direct intellectual
  ancestor of ReduntDB's virtual partitions. ReduntDB **corrects** the node-count coupling
  by fixing the VP count and using a node-independent partition map plus ownership
  epochs/fencing tokens, so adding a node moves the minimum data.
- **ADR-005 (Transactions):** Cassandra is the clearest counter-example. ReduntDB must keep
  source records transactional under MVCC snapshot isolation with a WAL, and must not adopt
  leaderless LWW or per-row Paxos as its transaction model.
- **ADR-006 (Projections):** tunable consistency, hinted-handoff-style deferred replay, and
  Merkle-based anti-entropy are strong patterns for maintaining and reconciling **derived**
  projections with explicit, inspectable lag — exactly the "configurable consistency for
  derived data" contract.
- **ADR-004 (Indexing):** Cassandra's scatter-gather secondary indexes are the anti-pattern
  ReduntDB avoids by making indexes independent, plannable, and commit-time maintained.
- **ADR-001 / ADR-003 (Storage):** the commitlog + memtable + SSTable + compaction path is
  a canonical fast-write LSM reference for the storage-engine comparison, while its
  tombstone/compaction costs argue for evaluating a B-tree substrate (redb) alongside an LSM.
- **ADR-008 (Concurrency):** Cassandra's shared-everything node memory and JVM runtime are
  the opposite of the shard-per-core, shared-nothing, native-Rust model ReduntDB targets.

---

## References

- Lakshman, A., Malik, P. *Cassandra: A Decentralized Structured Storage System.* LADIS
  2009. https://www.cs.cornell.edu/projects/ladis2009/papers/lakshman-ladis2009.pdf
- DeCandia, G. et al. *Dynamo: Amazon's Highly Available Key-value Store.* SOSP 2007.
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Chang, F. et al. *Bigtable: A Distributed Storage System for Structured Data.* OSDI 2006.
  https://research.google/pubs/pub27898/
- Apache Cassandra documentation (data model, architecture, consistency levels).
  https://cassandra.apache.org/doc/latest/
- Apache Cassandra — Architecture (token ring, vnodes, gossip, replication).
  https://cassandra.apache.org/doc/latest/cassandra/architecture/
- Apache Cassandra — Storage Engine (commitlog, memtable, SSTables, compaction, caches).
  https://cassandra.apache.org/doc/latest/cassandra/architecture/storage-engine.html
- Apache Cassandra — Lightweight transactions / Paxos and batches (CQL DML).
  https://cassandra.apache.org/doc/latest/cassandra/developing/cql/dml.html
- Apache Cassandra — Repair and anti-entropy (Merkle trees), and `gc_grace_seconds`.
  https://cassandra.apache.org/doc/latest/cassandra/operating/compaction/
- Lamport, L. *Paxos Made Simple.* 2001. https://lamport.azurewebsites.net/pubs/paxos-simple.pdf
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
