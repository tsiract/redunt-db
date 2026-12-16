# TiKV — Research Note

> Scope: deep-dive requested by `PLAN.md` §3.8 (and referenced alongside FoundationDB in
> §3.7) and required to remain consistent with `docs/plans/architecture/reduntdb-overview.md`.
> The purpose is to understand multi-Raft region sharding, MVCC-over-KV, Percolator 2PC,
> and the storage/compute split, then decide what ReduntDB should adopt or avoid.

TiKV is a distributed transactional key-value store written primarily in Rust, using
**RocksDB** as its local storage engine, **Raft** for replication, and a **Percolator-style
2PC** protocol layered over MVCC for distributed transactions. It is the storage layer
under TiDB: **TiDB is the stateless SQL/compute layer; TiKV is the stateful storage
layer**, and a separate **Placement Driver (PD)** acts as the cluster manager and
timestamp oracle.

## 1. What problem it solves

TiKV solves the problem of a **horizontally scalable, strongly consistent, transactional
KV store that can back a distributed SQL database**, without requiring a central
coordinator for every write.

Its key engineering problem: how to shard a huge keyspace across many nodes, replicate
each shard for fault tolerance, keep ranges balanced automatically, and still provide
ACID multi-key transactions — while pushing query computation down to where the data
lives. It answers this with **multi-Raft** (one Raft group per range), **tiered MVCC key
encoding**, and **coprocessor pushdown**.

## 2. Fundamental data model

- An ordered map of byte-string keys to byte-string values (a KV store, not relational).
- The logical, single keyspace is divided into contiguous key ranges called **Regions**.
- **MVCC encoding:** a user key `k` is physically stored as `k + timestamp_suffix`, so
  all versions of `k` sort together. A "get at timestamp T" scans the version chain and
  picks the newest version `<= T` (a tombstone marks deletes).
- **Transaction encoding (Percolator):** the keyspace has three logical families — data,
  **lock**, and **write** (commit) records — so a transaction can be recovered and
  committed from persisted state alone.
- TiDB's SQL layer encodes tables and secondary indexes as key prefixes over this same
  KV model (e.g. a row key is `table_id + row_id`, an index entry is
  `table_id + index_id + index_columns + row_id`).

## 3. Physical storage architecture

- Each TiKV node is a **Rust process** running many Raft groups.
- **RocksDB** is the local storage engine. Classically TiKV runs **two RocksDB instances**:
  one for the Raft log (`raftdb`) and one for KV data (`kvdb`); newer configurations may
  run further separated instances. RocksDB's LSM structure gives high write throughput
  and ordered iteration (needed for MVCC and range scans).
- **Multi-Raft:** every Region is its own independent Raft group, each with a leader and
  followers. A single TiKV node participates in hundreds/thousands of Raft groups.
  Consensus traffic for different Regions is independent, giving horizontal scaling of
  the consensus workload.
- **Region size** is bounded (a configured target, historically on the order of tens of
  mebibytes). Regions **split** when they grow past the target and **merge** when they
  shrink, keeping range sizes roughly uniform.
- A **Raft log** is appended, replicated to a quorum, and then applied; RocksDB is the
  materialized state machine.

## 4. Indexing architecture

- TiKV itself has **no secondary indexes**; like FoundationDB it exposes ordered KV.
- TiDB constructs secondary indexes as KV entries: each index row encodes the indexed
  columns plus the primary key, so an index lookup is a range scan that yields row keys.
- Because index maintenance is done inside the same TiDB transaction that writes the row,
  index and data stay consistent without a separate index-transaction protocol.

**Lesson for ReduntDB:** "index as ordered KV entry" is the same pattern as FDB, again
confirming ADR-004's independent, commit-time-maintained indexes — but ReduntDB wants
indexes as managed first-class objects rather than a SQL-layer encoding convention.

## 5. Transaction guarantees

- **Distributed ACID** across Regions and nodes, via a **2PC + MVCC** protocol in the
  Percolator style:
  1. The transaction picks a **start timestamp (start_ts)** from PD's TSO.
  2. It writes data records at `start_ts`, each protected by a **lock** record.
     One of the locks is designated the **primary** lock.
  3. On commit it obtains a **commit timestamp (commit_ts)**, writes a commit/write record
     for the primary, then removes locks and writes commit records for secondaries.
  4. A reader that finds a lock resolves it by consulting the primary to learn whether the
     transaction committed.
- **Atomicity** is guaranteed by the primary-lock decision point; recovery is possible
  because all intermediate state is persisted.
- **Isolation:** TiKV provides **snapshot isolation** by default (with a **pessimistic**
  transaction mode also available); it does not provide full serializability for arbitrary
  multi-key transactions, and it has bounded transaction size/lifetime limits similar in
  spirit to FoundationDB.

## 6. Concurrency model

- **MVCC** provides concurrent reads and writes without read/write blocking: readers see
  a consistent snapshot at their start timestamp; writers create new versions.
- **Pessimistic and optimistic** concurrency modes exist; optimistic mode detects conflicts
  at commit (like Percolator), pessimistic mode takes locks during execution to reduce
  abort-and-retry under contention.
- **Raft lease reads** / leader reads allow the Raft leader to serve strongly consistent
  reads without a round trip per read (with lease-based safeguards).
- Within a node, Raft apply is serialized per Raft group; work is dispatched across many
  groups and threads.

## 7. Distribution and replication model

- **Region-based sharding:** contiguous key ranges; each Region is replicated by a Raft
  group (commonly 3 replicas) placed across nodes/racks/regions.
- **PD (Placement Driver)** is the cluster brain:
  - allocates the global **TSO** (timestamp oracle) for MVCC and transactions,
  - stores cluster metadata (which node owns which Region, replica placement),
  - **schedules** Region leader/replica placement and balancing, and drives split/merge.
- **Leader-based writes:** all writes for a Region go through its Raft leader, which
  replicates to followers and commits on quorum.
- **Rebalancing:** PD detects skew and moves Regions (via snapshot + log catch-up) to
  balance load and data size, similar in spirit to ReduntDB's §8.6 migration outline.
- **Coprocessor pushdown:** aggregation/filtering is pushed into TiKV; a "coprocessor"
  executes the operator locally and returns reduced results, minimizing network transfer.

## 8. Consistency model

- **Linearizable** single-key ops via Raft; **snapshot isolation** for transactions.
- Leases and leader-based reads give strong read consistency without extra round trips.
- Reads are pinned to timestamps, so multiple retrievals at the same timestamp are
  mutually consistent (snapshot reads).

## 9. Known performance bottlenecks

- **Hot Regions.** A single Region (e.g. one tenant, or a monotonically increasing key
  prefix) can exceed a node's capacity; splits help only if the key distribution allows.
- **PD / TSO as a critical dependency.** TSO allocation is centralized in PD; it is a
  throughput and availability concentration point.
- **Cross-Region transactions.** Inter-Region 2PC costs extra round trips and lock
  contention; the protocol is much more expensive than a single-Region commit.
- **RocksDB compaction.** LSM background compaction consumes I/O and CPU and can cause
  latency spikes; large writes amplify through multiple levels.
- **Region size limits.** Very large transactions or values strain the bounded Region /
  Raft-log model and trigger limits or aborts.
- **Lock resolution latency.** Percolator reads that hit locks may block on resolving the
  primary transaction.

## 10. Which concepts ReduntDB should ADOPT (and why)

1. **Region-like range sharding as an alternative to pure hash partitioning.** ADR-007
   chooses virtual partitions, but TiKV validates **range** partitioning as a first-class
   option and shows how split/merge keeps ranges bounded (§8.3).
2. **Multi-group consensus (never one global Raft).** Directly matches ADR-007's
   "per-partition Raft groups, no single global consensus group." TiKV is the strongest
   concrete precedent for this.
3. **Ordered KV + MVCC key encoding.** Confirms ADR-004/ADR-005; versions tagged by a
   timestamp and sorted together is a clean design ReduntDB can mirror with `CommitTs`.
4. **Separate timestamp oracle ordering.** A monotonic time source that orders snapshots is
   useful; ReduntDB should provide one *without* making it a single global bottleneck.
5. **Snapshot reads pinned to a timestamp.** Matches ADR-005's snapshot isolation model.
6. **Coprocessor-style pushdown of filters/aggregates.** Relevant to ADR-006 computed
   projection fields and §7.2 query optimization: reduce data movement by computing where
   data lives.
7. **Two-RocksDB split (log vs data).** Validates keeping WAL/Raft-log storage separate
   from the data store (ADR-005, future Raft in ADR-007).

## 11. Which concepts ReduntDB should AVOID (and why)

1. **A single global TSO / PD bottleneck.** ReduntDB must not reintroduce a centralized
   coordination or timestamp service into the ordinary write path; ADR-007 explicitly
   separates control plane from data plane, and writes must not depend on it per-request.
2. **Percolator 2PC as the *default* transaction path.** Cross-partition 2PC is expensive.
   ReduntDB should make colocated single-partition transactions the fast path (§6.3) and
   treat distributed transactions as deferred (ADR-005 explicitly defers them).
3. **RocksDB's LSM write amplification and compaction tuning.** This is exactly the
   operational cost ADR-001 weighs against redb; TiKV's use of RocksDB is evidence the LSM
   is powerful but operationally heavy.
4. **A stateless-compute / stateful-storage split across a network boundary.** TiKV/TiDB
   split compute and storage. ReduntDB stays a modular monolith (ADR-008); it should not
   introduce a mandatory network hop between query and storage in Phase 1.
5. **Unbounded transaction size assumptions.** TiKV's bounded transactions are a reminder
   to document and enforce limits rather than pretend bulk transactions are free.

## How a transactional KV foundation supports higher-level abstractions

TiKV reinforces the FoundationDB lesson with a concrete production instance: a bare
ordered KV + MVCC + Raft foundation is enough to build a full distributed SQL database.
TiDB does not need to know about Regions or Raft; it emits KV range reads/writes and a
2PC commit, and TiKV makes those atomic and durable. Secondary indexes, joins, and query
execution are **derived constructions** over KV access patterns.

The two-layer separation also illustrates a trade-off ReduntDB must make deliberately:
TiKV/TiDB get clean scaling by splitting compute from storage at a network boundary, but
that boundary adds latency and operational surface. ReduntDB's flat-first model, physical
projections (ADR-006), and shard-per-core execution (ADR-008) aim to get similar scaling
while keeping compute close to data.

## Implications for ReduntDB

- **ADR-004:** Adopt ordered-KV index entries, but expose indexes as first-class managed
  objects rather than a SQL-layer encoding convention.
- **ADR-005:** Adopt timestamp-tagged MVCC snapshots; **avoid** making distributed 2PC the
  default — colocated single-partition transactions are the fast path, distributed
  transactions are deferred.
- **ADR-006:** Adopt coprocessor-style pushdown for computed/query-backed projection
  fields; keep projection maintenance incremental, not full recomputation.
- **ADR-007:** Adopt per-Region (per-partition) Raft groups and split/merge-style range
  management; avoid a single global consensus group or a central TSO in the write path.
- **ADR-008:** Keep compute and storage in one modular monolith process; avoid a mandatory
  network hop between query and storage in Phase 1.

## References

- TiKV documentation (architecture, multi-Raft, Regions, coprocessor). https://tikv.org/docs/
- TiKV source repository. https://github.com/tikv/tikv
- TiDB documentation (SQL layer, indexes, transactions). https://docs.pingcap.com/tidb/stable
- Placement Driver (PD) source repository. https://github.com/tikv/pd
- Peng, D., Dabek, F. *Large-scale Incremental Processing Using Distributed Transactions
  and Notifications* (Percolator). OSDI 2010. https://research.google/pubs/pub36726/
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm.*
  USENIX ATC 2014. https://raft.github.io/
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
