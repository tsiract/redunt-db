# YugabyteDB — Architecture Deep Dive

> Scope: Phase 0 research for ReduntDB. This document studies how a distributed database
> delivers transactional behavior without requiring every operation to run on one machine.
> It must remain consistent with `docs/plans/architecture/reduntdb-overview.md` (ADR-001..008).

## 1. What problem it solves

YugabyteDB is a **distributed SQL** database that aims to combine horizontally scalable,
fault-tolerant storage with the correctness of a transactional SQL system. Its explicit goal
is to avoid the compromises of shard-first systems (limited transactions, weak SQL) *and* the
availability limits of single-node relational databases, by distributing data across many
nodes while preserving ACID transactions and strong consistency.

For ReduntDB the interest is the **decoupling of the SQL/query layer from the distributed
transactional storage layer**: a PostgreSQL-compatible query engine sitting on top of a
sharded, replicated, MVCC key-value core. ReduntDB wants a similar clean split — a flat-record
logical layer over a partitionable, replicated storage substrate.

## 2. Fundamental data model

- **DocDB** is YugabyteDB's distributed document/data layer. It models data as **sharded,
  replicated documents** addressed by a **primary key**, and is heavily influenced by Google
  **Spanner** and its ideas (see §7). DocDB is the storage-and-transaction core; SQL is a
  layer above it.
- **APIs.** The same DocDB core backs multiple query interfaces:
  - **YSQL** — a PostgreSQL-compatible SQL layer (it reuses the PostgreSQL upper half — parser,
    planner, and parts of the executor — but replaces the local heap storage with DocDB).
  - **YCQL** — a Cassandra-compatible, semi-structured (CQL) API.
- **Keys.** Rows and index entries are encoded as ordered **DocKeys**. The *leading components*
  of the primary key determine **partitioning**: **hash partitioning** (via a hash of the
  leading key columns) spreads load evenly, while **range partitioning** supports ordered
  scans; composite schemes hash a prefix then range-sort the remainder. Key encoding is
  order-preserving so that range scans map directly onto ordered key scans.
- **Rows and secondary indexes** are all stored as DocDB key/values, so an index is a
  distributed table whose key is `(index_columns..., base_key...)` referencing the base row.

## 3. Physical storage architecture

- **RocksDB per tablet.** Each **tablet** (the unit of sharding/replication) is backed by its
  own **RocksDB** instance (an LSM-tree key/value store). DocDB uses RocksDB as the local
  durable substrate and layers the document model, MVCC, and transaction metadata on top.
- **LSM consequences.** RocksDB gives high write throughput via memtables + SSTables and log-
  structured merges, at the cost of **write amplification**, **compaction** CPU/IO, and
  read-amplification across levels. Compaction is a well-known background cost.
- **MVCC in DocDB.** Every key is prefixed with a **hybrid timestamp** (see §8), so multiple
  versions of a key coexist; older versions are reclaimed by RocksDB compaction once no
  snapshot needs them (similar to Postgres VACUUM but handled by compaction). Reads select the
  newest version ≤ the read timestamp.
- **Transaction metadata store.** A system **transactions table** (`system.transactions`)
  records the status of distributed transactions; each node also runs a **transaction manager**
  (a local status server) for the transactions it coordinates.
- **Provisional records (intents).** Uncommitted writes are stored as **provisional records**
  (intents) tagged with the transaction id; a later reader encountering an intent consults the
  transaction status table to decide whether to honor or ignore it. This is the standard
  write-intent + status-lookup pattern for distributed MVCC.

## 4. Indexing architecture

- **Indexes are distributed tables.** A secondary index is itself stored as DocDB rows spread
  across tablets and replicated by Raft — indexes are **independently distributed** rather
  than local to the base row's tablet.
- **Global vs. colocated (local) indexes.**
  - A **global index** is sharded independently of the base table; lookups may require a
    cross-node hop from index entry to base row, but the index is evenly distributed.
  - A **colocated/local index** lives in the same tablet as the base row, avoiding a network
    hop for index→row fetches within a partition, at the cost of coupling index and row load.
- **Index maintenance** happens transactionally with the base row using the same distributed
  transaction machinery — making the index update part of the same atomic commit as the row
  write.
- This "indexes are separate, distributed, transactionally maintained structures" property is
  the distributed echo of ReduntDB ADR-004 (independent indexes) and ADR-006 (indexes for
  projections).

## 5. Transaction guarantees

- YugabyteDB provides **distributed ACID transactions** with **snapshot isolation by default**
  and a **serializable** option. A transaction spans multiple tablets/nodes without requiring
  them to be colocated.
- **Distributed commit via two-phase commit (2PC).** A transaction manager coordinates
  participants on the involved tablets: writes are staged as provisional records (intents),
  then a prepare/commit protocol records the decision in the transaction status table, after
  which intents are resolved to committed values.
- **Hybrid Logical Clock (HLC)** supplies a globally meaningful, monotonically increasing
  timestamp used as the MVCC version; HLC combines physical wall-clock time with a logical
  counter so that causality is preserved even when clocks drift modestly.
- **Single-tablet (single-shard) transactions** are dramatically cheaper than cross-tablet
  ones because they avoid 2PC coordination. This cost gradient is central to ReduntDB's
  transaction-scope analysis (PLAN.md §6.1) and its preference for colocation (§8.4).

## 6. Concurrency model

- Concurrency is **per-tablet**: each tablet has a Raft leader that serializes writes for that
  tablet; different tablets commit independently and in parallel.
- Cross-tablet concurrency is managed by the **distributed transaction protocol** and conflict
  detection rather than a global lock — much like a partitioned MVCC system.
- The **CQL/SQL front ends** run in separate processes (`yb-tserver` hosts both the DocDB
  tablets and the query layers; query execution may be pushed to the tablet's node), so work
  scales with the number of tservers.

## 7. Distribution and replication model

- **Cluster roles.**
  - **yb-master** nodes (a Raft group) own cluster metadata: tablet placement, cluster
    configuration, and system catalog — analogous to Spanner's placement driver. They form the
    **control plane**.
  - **yb-tserver** nodes host tablets (storage + query) — the **data plane**.
- **Tablet-based partitioning.** A table is split into many **tablets** by hash or range on
  the primary key. Tablets are the **atomic unit of replication, placement, and rebalancing**.
  This is the same conceptual move ReduntDB makes with **virtual partitions** (ADR-007):
  identity (row key) ≠ routing (partition/tablet) ≠ placement (node) ≠ location (disk).
- **Raft replication.** Each tablet is a **Raft group** with a configurable replication factor
  (commonly 3). One tablet replica is the **Raft leader** and serves writes; followers replicate
  the log and can serve consistent reads. Log-based replication + quorum commit is the same
  model ReduntDB plans per-partition (ADR-007, RF=3), and it uses Raft as studied in the Raft
  paper rather than a single global consensus group.
- **Automatic rebalancing.** yb-master continuously moves/creates tablet replicas to balance
  data and load across tservers and to restore replication factor after failures. Tablets are
  small enough to migrate cheaply.
- **Node failures and recovery.** On a tserver failure, affected tablets re-elect leaders among
  surviving replicas; **under-replicated** tablets are re-replicated onto healthy nodes by
  yb-master. A rejoining node catches up via Raft log replay and/or snapshot transfer.
- **Cross-partition transactions.** Transactions touching multiple tablets use the distributed
  transaction protocol (§5); the system explicitly charges a coordination cost for them and
  encourages schema design (colocation) that keeps related rows in one tablet.

## 8. Consistency model

- **Strong, single-row (single-tablet) consistency** on the Raft leader; **linearizable**
  reads are achievable on the leader.
- Distributed transactions yield **snapshot isolation** (default) or **serializable**,
  consistent with the HLC-timestamped MVCC store.
- **Follower reads** can be served at a chosen timestamp, trading freshness for latency
  (bounded staleness via read-time selection), using the Raft log's timestamped history.
- This timestamped, snapshot-based consistency is the model ReduntDB references for
  **snapshot consistency** and **version-aware reads** on derived data (§3.3, §6.2).

## 9. Known performance bottlenecks

- **Cross-tablet / cross-node transaction coordination.** 2PC + status lookups add latency and
  throughput cost; colocation is the primary mitigation.
- **RocksDB compaction** consumes CPU and I/O and causes tail-latency variance; write
  amplification is inherent to LSM.
- **Read amplification** through LSM levels for cold data.
- **Leader concentration**: hot tablets funnel writes to a single Raft leader per tablet.
- **Clock dependence.** HLC tolerates bounded drift but very large clock skew is a risk
  (Spanner uses TrueTime; HLC avoids the extra hardware but requires disciplined clocks).
- **Rebalancing traffic** competes with foreground traffic during topology changes.

## 10. Which concepts ReduntDB should ADOPT (and why)

- **Tablet-style partitioning as the unit of replication and movement.** ADR-007's virtual
  partitions are the same idea; YugabyteDB validates that small, movable partitions with
  per-group replication are the right granularity.
- **Per-partition Raft groups (RF=3) with a leader-based write path and quorum commit.** This
  is exactly ADR-007's replication plan, and YugabyteDB demonstrates it at scale rather than a
  single global consensus group.
- **Control plane / data plane separation** (masters vs tservers) — mirrors ReduntDB's
  control-plane (metadata, placement, rebalancing) vs data-plane (reads/writes/WAL/MVCC)
  split (overview §3.5).
- **Hybrid-Logical-Clock MVCC timestamps** — a practical, low-infrastructure alternative to
  Spanner's TrueTime for globally ordered versions and consistent snapshots; relevant to
  ADR-005's `CommitTs` version chains.
- **Provisional records (intents) + a transaction status table** as a durable, inspectable
  record of in-flight transactions — the pattern ReduntDB's future distributed transactions
  would follow (deferred beyond Phase 0).
- **Colocation to avoid cross-partition coordination** — reinforces ReduntDB's plan to
  colocate related records (`orders`, `order_items`, `order_flat`) by shared partition key
  (§8.4, overview §3.5).
- **Order-preserving key encoding decoupling logical keys from physical placement** — the
  same separation ReduntDB needs between record identity and routing (ADR-002/007).
- **RocksDB as an evaluated substrate.** YugabyteDB's use of RocksDB per tablet is concrete
  evidence for ADR-001's evaluation of RocksDB (LSM write throughput vs operational cost).

## 11. Which concepts ReduntDB should AVOID (and why)

- **Distributed transactions as the default path.** ReduntDB defers distributed transactions
  until the local model is validated (ADR-005, PLAN.md §14); every 2PC step YugabyteDB pays is
  a cost ReduntDB avoids by preferring local, colocated transactions.
- **Reusing PostgreSQL's heap/planner wholesale as the query layer.** ReduntDB is not building
  a PostgreSQL-compatible engine, and it must not inherit relational-first planning or JOIN-
  centric execution.
- **Making every operation a distributed consensus round.** ReduntDB keeps synchronous local
  execution and reserves async/coordination for network/IO/cross-shard work (ADR-008).
- **Unbounded reliance on clock assumptions without safeguards.** ReduntDB should treat HLC-
  style timestamps as a design input but keep ownership epoch/fencing tokens as the safety
  mechanism for migration (ADR-007), not clocks alone.
- **LSM's unavoidable compaction/write-amplification tax in Phase 1.** ReduntDB chooses redb
  (B-tree) as the Phase 1 substrate precisely to avoid LSM operational cost while keeping the
  option open (ADR-001).
- **Treating RocksDB as mandatory** rather than one evaluated option with a real C++ toolchain
  and write-amplification cost.

## Implications for ReduntDB

- YugabyteDB is the strongest distributed-DB reference for **ADR-007**: it proves that
  **per-partition (tablet) Raft groups at RF=3**, a **control-plane/data-plane split**, and
  **small movable partitions** are a sound, production-grade design — the same shape as
  virtual partitions + partition map + ownership epochs, without a single global consensus
  group.
- Its **HLC-timestamped MVCC** and **intent/status-table** machinery are the concrete
  reference for the *deferred* distributed-transaction work behind **ADR-005**; Phase 0 adopts
  only the local snapshot-isolation portion.
- Its **colocation-vs-cross-partition cost gradient** directly justifies ReduntDB's plan to
  colocate related records and projections (overview §3.5, PLAN.md §8.4) and its avoidance of
  global coordination in ordinary writes.
- Its **per-tablet RocksDB** usage keeps **ADR-001's** RocksDB-vs-redb trade-off honest: LSM
  buys write throughput at a real compaction/write-amplification cost, which is why Phase 1
  tentatively prefers the simpler B-tree substrate.

## References

- YugabyteDB Documentation (official home): https://docs.yugabyte.com/
- YugabyteDB architecture (DocDB, tablets, Raft): https://docs.yugabyte.com/preview/architecture/
- DocDB design overview: https://docs.yugabyte.com/preview/architecture/docdb/
- YugabyteDB transactions (distributed ACID, isolation): https://docs.yugabyte.com/preview/architecture/transactions/
- Hybrid Logical Clock / hybrid time: https://docs.yugabyte.com/preview/architecture/transactions/hybrid-logical-clock/
- YugabyteDB replication and Raft: https://docs.yugabyte.com/preview/architecture/replication/
- YugabyteDB sharding and tablet splitting: https://docs.yugabyte.com/preview/architecture/docdb-sharding/
- RocksDB documentation: https://rocksdb.org/
- Corbett, J. C., et al. — *Spanner: Google's Globally-Distributed Database*, OSDI 2012.
- Kulkarni, S. S., Demirbas, M., Madappa, D., Avva, B., & Leone, M. —
  *Logical Physical Clocks and Consistent Snapshots in Globally Distributed Databases*, 2014.
- Ongaro, D., & Ousterhout, J. — *In Search of an Understandable Consensus Algorithm*
  (Raft), USENIX ATC 2014. https://raft.github.io/
