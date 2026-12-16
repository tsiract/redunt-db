# TiDB — Research Note

> Scope: deep-dive requested by `PLAN.md` §3.8 and required to remain consistent with
> `docs/plans/architecture/reduntdb-overview.md` (ADR-001..008). Read it together with
> `docs/inspirations/tikv.md` (the storage layer) and `docs/inspirations/storage-engine-comparison.md`;
> TiDB is the **SQL/compute** half of the TiDB/TiKV system, so duplication is deliberately
> kept to the minimum needed to explain the compute side.

TiDB is a **stateless, MySQL-protocol-compatible, horizontally scalable SQL database**. It
stores no user data itself: all persistent state lives in **TiKV** (a distributed
transactional ordered KV store) and cluster semantics come from **PD** (the Placement Driver,
which hosts the timestamp oracle and placement metadata). A separate columnar replica layer,
**TiFlash**, serves analytical (HTAP) queries. The defining architectural idea is the
**separation of a stateless SQL/compute tier from a stateful storage tier**.

## 1. What problem it solves

TiDB solves the problem of **running a familiar SQL (MySQL-compatible) database that scales
horizontally and stays strongly consistent**, without sharding the application or giving up
transactions. The engineering problems it targets:

- Serve a relational schema, secondary indexes, and transactions on top of a bare ordered-KV
  store (it does not invent a new storage layer for SQL).
- Scale **query and compute capacity independently of storage capacity** — add stateless TiDB
  nodes to add SQL throughput, add TiKV nodes to add storage/throughput.
- Keep data strongly consistent and transactional across a sharded, replicated keyspace.
- Serve **both** transactional and analytical workloads from one system (HTAP) via the columnar
  TiFlash replica.

## 2. Fundamental data model

- **Logical model: relational.** TiDB presents databases, tables, secondary indexes, and SQL.
  The application sees relational/ACID semantics; the physical foundation underneath is KV.
- **Physical encoding: relational → ordered KV.** In a TiKV-style keyspace that is an ordered
  map of byte-string keys to byte-string values, TiDB encodes:
  - a **row** as a key `t{tableID}_r{rowID}` → the row value (a table has a numeric internal
    `tableID`; the row has a `rowID`, or the row's primary key, or an encoded integer handle);
  - a **secondary index entry** as `t{tableID}_i{indexID}_{indexed_columns}_{rowID}` → value
    (unique indexes carry the value as an emptiness check; non-unique encode the row handle).
- Because both row and index records live in the *same* ordered keyspace and are written in the
  *same* transaction, index/data consistency is transactional, not a separate protocol.
- A table's data is therefore just a **key prefix**; a range scan over a prefix is a table scan,
  and a scan over an index prefix yields the row handles for a lookup. This is the same
  "relational-as-KV-prefix" encoding described in `docs/inspirations/tikv.md` §2.

## 3. Physical storage architecture

```
      MySQL clients
           |  (MySQL wire protocol)
   ┌───────┴────────┐   stateless, scale horizontally
   │  TiDB  │  TiDB  │   (SQL parse/plan/execute; caches metadata + statistics)
   └───────┬────────┘
           |  KV API (Get / Scan / Prewrite / Commit) + coprocessor calls
   ┌───────┴──────────────────────────────┐
   │  TiKV (stateful, Raft-replicated)     │      PD: TSO + placement + scheduling
   │  Region → RocksDB (per-node)          │
   └───────────────┬───────────────────────┘
                   |  Raft learner replication
             ┌─────┴─────┐
             │  TiFlash   │  columnar replica for analytical reads (MPP)
             └───────────┘
```

- **TiDB nodes are stateless.** A TiDB server holds no durable user data; it parses SQL, plans,
  fetches/streams KV rows via TiKV, and pushes computation down. Because it holds no data, any
  TiDB node can serve any request and nodes can be added/removed freely behind a load balancer.
- **TiKV is the durable store.** Each TiKV node materialises Regions into a local **RocksDB**
  LSM; a Raft log replicates each Region (see `docs/inspirations/tikv.md` §3).
- **PD** owns cluster metadata (which node holds which Region), drives scheduling/split/merge,
  and allocates the global **TSO** used by transactions.
- **TiFlash** keeps a **columnar** replica of selected tables, fed by **Raft learner**
  replication from TiKV, for vectorized/MPP analytical execution.
- The SQL tier's own "storage" is caches: schema/metadata cache and **statistics** for cost
  estimation; plans are cached too.

## 4. Indexing architecture

- **Secondary indexes are KV entries** (see §2). An index lookup is a range scan over the index
  prefix returning row handles, optionally followed by a point/range fetch of the base rows.
  The optimizer may choose a **covering** index when it already contains all needed columns.
- **Clustered vs non-clustered tables.** A table can be stored clustered by primary key (the PK
  *is* the row key) or non-clustered (an extra integer handle is the key, and the PK is a unique
  index). This choice affects lookup cost and hotspot behaviour.
- **Global vs local index semantics.** Index entries are globally ordered in the shared
  keyspace, so an index scan naturally spans Regions; TiDB additionally supports index
  visibility flags and index merge for some plans.
- **TiFlash columnar indexes**. TiFlash stores data columnar; it uses min/max statistics
  (zone-map-like) to prune data and relies on vectorized scan + MPP exchange for analytical
  joins/aggregations rather than classic B-tree indexes.
- **Statistics and CBO.** A cost-based optimizer depends on table/index statistics (histograms,
  counts) collected from the storage layer; stale statistics are a real source of bad plans.

## 5. Transaction guarantees

- **Distributed ACID** across Regions/nodes, implemented as **Percolator-style 2PC over MVCC**
  (see `docs/inspirations/tikv.md` §5):
  1. obtain `start_ts` from PD's TSO;
  2. prewrite data at `start_ts` with locks (one designated **primary**);
  3. obtain `commit_ts`, commit the primary, then release locks / commit secondaries;
  4. a reader encountering a lock resolves it via the primary.
- **Isolation: snapshot isolation** by default. TiDB offers two client transaction modes —
  **optimistic** (conflicts detected at commit; abort/retry) and **pessimistic** (locks taken
  during execution to reduce abort storms). Strict serializability is not guaranteed for
  arbitrary multi-key transactions.
- **Bounded transactions.** Transaction size and lifetime are capped (a documented limit),
  because the conflict model and Region/Raft-log model do not support arbitrarily large or
  long transactions.
- **DDL is a distinct, online path.** Schema changes are executed as jobs in a dedicated queue
  with a single **DDL owner**; multi-version schema and "add index" as a background backfill
  make many DDLs online. DDL is coordinated cluster-wide and is separate from DML transactions.

## 6. Concurrency model

- **Compute scales out, not up.** Concurrency is achieved by running many stateless TiDB nodes,
  each executing many queries, and by TiKV's per-Region internal concurrency.
- **MVCC on storage** gives non-blocking reads at a snapshot (`start_ts`).
- **Coprocessor pushdown.** Filters and partial aggregation execute inside TiKV on the nodes
  holding the data; TiDB receives reduced results, cutting network transfer. TiFlash extends this
  with an MPP (massively parallel) mode for cross-node joins/aggregations.
- **Statistics/metadata caching** lets the planner run locally and cheaply; correctness of
  cached schema is maintained by coordinating with the DDL owner.
- There is **no global lock** on the ordinary DML path; the main coordination point is the TSO
  (see §9).

## 7. Distribution and replication model

- **Sharding is done by TiKV, not TiDB.** Data is split into contiguous **Regions**, each a Raft
  group with a leader (commonly 3 replicas) placed by PD.
- **PD (Placement Driver)** is the control plane: TSO allocation, Region→node mapping, and the
  scheduler that balances leaders/replicas, splits/merges Regions, and enforces **placement
  rules**.
- **Placement rules** let an operator express constraints/rules (by labels, role, or
  geo-location) to control where copies live.
- **TiFlash replicas** are added as **Raft learners**: TiKV replicates the Region to TiFlash,
  which materialises a columnar copy without participating in the Raft quorum.
- **TiDB is outside the data path topology**: because it is stateless, it does not "own" data and
  can be scaled independently of storage.

## 8. Consistency model

- **Linearizable** single-key operations (Raft) and **snapshot-isolated** multi-key transactions;
  reads pinned to a timestamp are mutually consistent.
- **TiFlash reads are replicated asynchronously.** To serve an analytically consistent read at a
  chosen timestamp, TiDB can perform a **consistency read** that waits for the TiFlash learner to
  catch up to the required snapshot; otherwise a TiFlash read may be slightly behind TiKV.
- **DDL consistency** is enforced by a monotonic schema version negotiated across TiDB nodes and
  the DDL owner.

## 9. Known performance bottlenecks

- **TSO / PD concentration.** The Timestamp Oracle is centralized; it is designed to batch and
  hand out timestamps in bulk, but it remains a logical concentration point for transaction
  rate and a dependency for correctness.
- **Hot Regions from monotonic keys.** An auto-increment primary key creates a write hotspot on
  the last Region; TiDB's answer is `AUTO_RANDOM`/sharded keys and Region scatter, not a change
  in the fundamental model.
- **Cross-Region transactions.** Percolator 2PC that spans Regions/nodes costs extra round trips
  and lock contention versus a single-Region commit.
- **Stale statistics.** Cost estimation degrades with stale/incomplete statistics, producing
  poor plans (bad index choice, bad join order).
- **DDL latency.** Online DDL still involves coordinated, possibly multi-step jobs (especially
  large index builds) and can be slow/blocking for some operations.
- **Transaction limits.** Oversized/long transactions are rejected or abort; the bounded model
  is a hard constraint, not a soft preference.
- **TiFlash lag.** Analytical reads can lag the transactional copy; consistency reads trade
  latency for freshness.

## Feature-by-feature analysis

| Mechanism | Verdict | One-line justification |
|-----------|---------|------------------------|
| SQL layer over TiKV (relational-as-KV encoding) | **Adapt** | Reuse "compose query semantics over an ordered KV foundation" (ADR-004) but keep the SQL/query surface a thin layer, not a second system. |
| Stateless TiDB compute | **Adapt** | Validate that compute is data-heavy-state-free; but keep compute *in-process* with storage (ADR-008) instead of across a network boundary. |
| Coprocessor pushdown | **Adopt** | Compute filters/aggregates where the data lives — directly informs ADR-006 computed/query-backed projection fields and §7.2 query execution. |
| TiFlash MPP (columnar HTAP) | **Adapt** | Two physical representations of one logical dataset is exactly the source-record vs. projection idea (ADR-006); adapt the *idea*, not the columnar engine. |
| TSO oracle (PD) | **Avoid** | A centralized timestamp service in the write path contradicts ADR-007's control/data-plane split and "no global coordination on ordinary writes". |
| Percolator-style distributed transactions | **Avoid** (as default) | Correct but expensive; ADR-005 defers distributed commit and makes colocated single-partition transactions the fast path. |
| Online DDL (single DDL owner, multistate schema, background index build) | **Adapt** | Adopt online/blue-green schema evolution ideas for projections (ADR-006 rebuild), but avoid a global DDL owner as the only path. |
| Placement rules | **Adopt** | Declarative placement/policy is the right shape for ADR-007's control plane (replica placement, topology/tenant rules). |

## Implications for ReduntDB

- **ADR-004 (indexing):** TiDB confirms that secondary indexes can be ordered-KV entries
  maintained inside the same write transaction. ReduntDB adopts the *contract* (order-preserving
  `IndexKey`) but keeps indexes as **first-class managed objects** rather than a SQL-layer
  encoding convention.
- **ADR-005 (transactions):** Adopt timestamp-ordered MVCC snapshots; **avoid** making Percolator
  2PC the default. Colocated single-partition transactions are the fast path; distributed commit
  stays deferred.
- **ADR-006 (projections):** Adopt coprocessor-style pushdown and the "two physical
  representations" (write model vs. read model) idea for computed/query-backed projection
  fields; keep maintenance **incremental**, never full recomputation.
- **ADR-007 (partitioning):** Adopt declarative **placement rules** and a control plane distinct
  from the data plane; **avoid** a single global TSO in the ordinary write path.
- **ADR-008 (concurrency):** TiDB's stateless-compute scaling is instructive, but ReduntDB stays
  a **modular monolith**; compute and storage live in one process with no mandatory per-query
  network hop.
- **ADR-001 (storage engine):** TiDB/TiKV support the general shape of a KV substrate under a
  logic layer, but they are not candidate substrates — they are a distributed system far above
  ReduntDB's low-operational-complexity Phase 1 target.

## References

- TiDB documentation (architecture, SQL layer, transactions, DDL, TiFlash). https://docs.pingcap.com/tidb/stable
- TiDB source repository. https://github.com/pingcap/tidb
- TiKV documentation and source (storage layer). https://tikv.org/docs/ and https://github.com/tikv/tikv
- Placement Driver (PD) source (TSO, scheduling, placement rules). https://github.com/tikv/pd
- Peng, D., Dabek, F. *Large-scale Incremental Processing Using Distributed Transactions and
  Notifications* (Percolator). OSDI 2010. https://research.google/pubs/pub36726/
- Huang, D. et al. *TiDB: A Raft-based HTAP Database.* VLDB 2020.
  https://www.vldb.org/pvldb/vol13/p3072-huang.pdf
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- ReduntDB `docs/inspirations/tikv.md`, `docs/inspirations/storage-engine-comparison.md`,
  `docs/plans/architecture/reduntdb-overview.md`.
