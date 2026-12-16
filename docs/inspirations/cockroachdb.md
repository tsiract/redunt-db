# CockroachDB — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0. This document must stay
> consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> Scope: the *internal architecture* of CockroachDB, not its marketing feature list.
> Focus areas requested by `PLAN.md` §3.4: transaction coordination and the true cost of
> distributed consistency.

---

## 1. What problem it solves

CockroachDB is a **distributed, geo-replicated, transactional SQL database** that tries to
combine three properties that traditional systems treat as mutually exclusive:

- A relational SQL interface (PostgreSQL wire protocol) with a **single logical database**
  across many machines.
- **ACID transactions with serializable isolation** as the default, spanning arbitrary
  keys and ranges on different nodes.
- **Horizontal scalability and survivability**: nodes can be added/removed and replicas
  can survive disk, node, or (with geo-distribution) datacenter failures.

It is essentially an open, commodity-hardware reimplementation of the ideas in Google
Spanner, decomposed into many independently-replicated units instead of one global Paxos
group, so that no single node is a correctness or throughput bottleneck.

The problem it solves for ReduntDB's research: **how to do transactions and strong
consistency across a horizontally-partitioned key space**, and what that costs.

---

## 2. Fundamental data model

- **Relational at the surface, key–value underneath.** Users see SQL tables, rows, and
  columns. Internally, every table and secondary index is encoded into a giant,
  **ordered (lexicographically sorted) key–value map** — CockroachDB's "monolithic sorted
  map" abstraction over the whole cluster.
- A table row becomes at least one KV pair. The key encodes the table identifier, the
  primary-key columns, and a primary-index marker; the value encodes the remaining
  non-key columns. This is why the primary key is physically load-bearing: it determines
  key order and therefore locality.
- Secondary indexes are stored as **separate KV entries** in the same sorted map. A
  secondary-index key is `(indexID, indexed columns..., primary key...)`, and the value is
  empty or a stored (covering) column set. The trailing primary key makes each entry
  unique and lets the engine fetch the base row when the index does not cover all needed
  columns.
- MVCC is encoded *inside the key*: each logical key is suffixed with a timestamp so that
  multiple versions live in the same ordered key space and a range scan naturally walks
  versions in time order.

This "everything is an ordered KV entry, and indexes are independent entries" idea is
directly relevant to ReduntDB, which wants **independent index structures** (ADR-004).

---

## 3. Physical storage architecture

- **Pebble** (CockroachDB's own RocksDB-inspired **LSM-tree** engine, written in Go) is the
  on-disk KV substrate on each store. It provides a WAL, memtables, SSTables, and leveled
  compaction. (CockroachDB migrated off RocksDB to Pebble.)
- Each node runs one **Store**, which hosts many **Ranges**. A Range is a contiguous span
  of the sorted key space with a target size on the order of hundreds of MiB (512 MiB
  default in recent versions).
- A Range is the **atomic unit of replication, rebalancing, and Raft consensus**. Ranges
  split as they grow and merge when they shrink.
- The layout is therefore layered: SQL → ordered KV map → Ranges → Pebble (LSM) on each
  replica.
- Write path: a write is serialized through Raft to a quorum of replicas, applied to the
  range's Pebble instance, and acknowledged. Durability comes from the Raft log (a WAL)
  replicated to a quorum.

---

## 4. Indexing architecture

- **Primary index = the table data itself.** The table's rows *are* the sorted map entries
  keyed by primary key; there is no separate heap + index indirection like PostgreSQL.
- **Secondary indexes are independent sorted structures** (their own ranges), keyed by the
  indexed columns plus the primary key, optionally carrying covering columns.
- **Inverted indexes** (for JSONB-style fields and arrays) and **full-text-style GIN-like
  indexes** exist as additional index flavors.
- **Hash-sharded indexes** (`CREATE INDEX ... USING HASH`) deliberately prepend a
  computed hash bucket to the key to spread *monotonically increasing* key values (e.g.
  sequential IDs, timestamps) across many ranges — a direct hotspot-mitigation technique.
- Indexes are maintained transactionally with the base table: an index write is part of
  the same transaction's KV batch, so index and data are committed atomically.

---

## 5. Transaction guarantees

- **Default isolation: SERIALIZABLE.** CockroachDB does not default to snapshot isolation
  the way PostgreSQL does; it aims for the stronger serializable (and, for single-key
  linearizable) guarantee. This is a deliberate design choice that shapes the whole
  system.
- **Distributed transactions use two-phase commit (2PC)** layered on top of per-range
  Raft. A transaction touching keys in several ranges picks one range to hold the
  **transaction record**; the coordinator (the node that received the request — the
  **gateway**) drives prepare/commit across all involved ranges.
- Within a range, Raft gives *local* atomicity and durability; **2PC stitches ranges
  together** into a single atomic transaction across the cluster.
- Writes are first laid down as **intents** — provisional MVCC values. A reader that
  encounters an intent either waits or **pushes** the intent's timestamp (`PushTxn`) to
  see whether it can proceed; if the intent's transaction is still live and cannot be
  pushed past the reader, the reader waits or the transaction is aborted.
- Atomicity is realized by resolving intents at commit time; the transaction record acts
  as the single decision point.

---

## 6. Concurrency model

- **MVCC + timestamp ordering.** Every transaction is assigned a timestamp; serializability
  is enforced by making sure no transaction can commit a write that would invalidate
  another transaction's already-observed reads.
- **Timestamp cache:** each range tracks the timestamps of recent reads so that a
  concurrent write to an already-read key is forced to take a *later* timestamp, preserving
  serializability without heavy locking.
- **Hybrid Logical Clock (HLC):** provides globally-comparable timestamps that track wall
  time but remain monotonic under clock skew and within a bounded uncertainty window. It
  underpins both MVCC timestamps and transaction ordering.
- **Contention handling is a hybrid of optimistic and locking behavior:** typically
  lock-free, but conflicting writers establish intent locks, and readers may push or wait.
  **Randomized transaction priorities** give a total order for deadlock avoidance, so a
  victim is chosen deterministically rather than deadlocking.
- Conflicts surface to applications as **retryable errors** (serialization failures), which
  the client or the built-in transaction retry loop must handle.

---

## 7. Distribution and replication model

- **Range-based partitioning.** The key space is divided into Ranges; each Range is placed
  on a set of nodes.
- **Per-range Raft groups** (replication factor 3 by default) provide replication
  *without a single global consensus group*. This is the architectural key: consensus is
  sharded along with the data, so throughput scales with the number of ranges.
- **Leaseholders:** within each Raft group, the leader additionally holds a **range lease**.
  The leaseholder can serve consistent **local reads** without a Raft round-trip, which is
  the single biggest lever for read latency. Leases can be transferred to move read load.
- **Range rebalancing:** a decentralized allocator/rebalancer moves replicas and transfers
  leases to equalize load and storage across nodes, and to restore replication factor after
  a failure. Movement is a snapshot + catch-up replication process, not a cold copy.
- **Distributed SQL execution (DistSQL):** the SQL planning/execution layer is itself
  distributed. A query is planned into a tree of processors (table readers, joiners,
  aggregators, routers) that are pushed to the nodes owning the relevant ranges, so that
  filtering and aggregation happen near the data. Modern versions use a **vectorized
  execution engine**.

---

## 8. Consistency model

- **Serializable** by default (strongest practical SQL isolation), with linearizable
  single-key operations.
- **Closed timestamps / follower reads:** CockroachDB tracks how far each range's MVCC
  history is "closed," so a follower (non-leaseholder) can serve a *consistent, slightly
  stale* read at or before the closed timestamp without contacting the leaseholder. This
  "follower read" (`AS OF SYSTEM TIME` / `follower_read_timestamp()`) trades a bounded
  staleness for locality — a **tunable consistency / bounded staleness** idea.
- The system explicitly exposes **how stale** a follower read is, rather than silently
  returning stale data — the same "never claim freshness you don't have" principle
  ReduntDB adopts for projections.

---

## 9. Known performance bottlenecks

- **Distributed-consistency cost is the dominant cost.** A cross-range write pays Raft
  round-trips *per range* plus 2PC coordination; a cross-region write pays WAN latency
  multiple times. CockroachDB's own engineering writing treats the number of Raft/2PC
  round-trips as the fundamental latency currency ("a range of round trips").
- **Serializable-by-default ⇒ retry storms under contention.** Hot rows cause serialization
  failures and transaction retries, which can amplify load.
- **Hotspots from monotonic keys.** Sequential IDs or timestamps concentrate writes on the
  last range, creating a write hotspot; this is precisely why hash-sharded indexes exist.
- **Write amplification** from the LSM engine + Raft log + 2PC intents.
- **Coordinator/gateway failure** complicates in-flight distributed transactions (recovery
  logic must resolve orphaned intents).
- **Clock/lease management overhead** and the need for bounded clock skew.

---

## 10. Which concepts ReduntDB should ADOPT (and why)

- **Partition the key space into independently-replicated units and replicate each with its
  own Raft group.** This is exactly ADR-007's "per-partition Raft groups, RF=3, no single
  global consensus group." CockroachDB's per-range Raft is strong validation that this
  scales.
- **The leaseholder idea for local reads.** ReduntDB should serve consistent reads from the
  local owner/shard a partition lives on, avoiding a network round-trip — mapped onto the
  shard-per-core execution model (ADR-008).
- **A globally-comparable logical clock (HLC)** for MVCC timestamps and version ordering,
  which fits ReduntDB's `CommitTs`-tagged version chains (ADR-005) and helps across nodes
  later.
- **Independent secondary-index structures** keyed by indexed columns + primary key +
  optional covering columns (ADR-004).
- **Bounded-staleness, explicitly-reported reads** for follower/derived data — directly
  relevant to ReduntDB projections that may be stale, and to exposing lag metadata
  (ADR-006).
- **Hotspot-mitigation techniques** (hash-sharded / bucketed keys). Critically, ReduntDB's
  chosen identifier **UUIDv7 is time-sortable** (ADR-002), which risks the *same* monotonic
  hotspot CockroachDB mitigates: ReduntDB must adopt analogous bucketing/sharding when a
  time-ordered key becomes a write hotspot.
- **Distributed SQL execution (push computation to the data owner).** ReduntDB's query
  engine should plan to run filtering/aggregation on the shard that owns the partition.

## 11. Which concepts ReduntDB should AVOID (and why)

- **Mandatory serializable isolation and global 2PC as the default path.** ADR-005 targets
  **snapshot isolation on a single node first**, with distributed transactions explicitly
  **deferred**. CockroachDB shows the price of serializable-everywhere: retries, round-trip
  amplification, and complexity. ReduntDB should keep strong guarantees available but not
  imposed on every write.
- **Paying a coordinator/consensus cost for ordinary local writes.** ReduntDB prefers local
  transactions and colocation (ADR-007 §3.5); cross-partition operations must be explicit
  and measured, not the default.
- **A single monolithic key space for everything.** ReduntDB keeps identity, routing, and
  location separate (ADR-007); it should not let physical key ordering dictate semantics the
  way the monolithic sorted map does.
- **Relying on universal wall-clock-comparable timestamps as the *only* concurrency control
  mechanism.** It is elegant but drags in clock-skew assumptions and retry semantics that a
  single-node-first design need not accept yet.
- **A custom consensus implementation.** Consistent with `PLAN.md` §14 / §11 Exp. 8,
  ReduntDB should test an established Raft implementation rather than write its own.

---

## Implications for ReduntDB

CockroachDB is the primary reference for ReduntDB's **distribution and transaction**
decisions and the strongest warning about **distributed consistency cost**:

- **ADR-007 (Partitioning):** adopt per-partition Raft groups, leaseholder-style local
  reads, and rebalancing by snapshot + catch-up. CockroachDB's per-range Raft is the direct
  precedent for per-virtual-partition Raft.
- **ADR-005 (Transactions):** ReduntDB does *not* adopt CockroachDB's serializable + global
  2PC default. Snapshot isolation locally, distributed transactions deferred. The lesson is
  *why* distributed transactions are deferred: the round-trip and retry cost.
- **ADR-002 (Identifiers):** UUIDv7's time-sortability is a hidden hotspot risk identical to
  CockroachDB's sequential-key problem; adopt bucketing/hash-sharding as the mitigation.
- **ADR-008 (Concurrency):** leaseholder-style local reads align with "serve reads on the
  shard that owns the data."
- **ADR-004 (Indexing):** secondary indexes as independent key-space structures is confirmed
  good practice.

---

## References

- CockroachDB documentation — https://www.cockroachlabs.com/docs/
- CockroachDB design documents (repository `docs/design.md` and design wiki) —
  https://github.com/cockroachdb/cockroach/blob/master/docs/design.md
- Taft et al., *CockroachDB: The Resilient Geo-Distributed SQL Database*, SIGMOD 2020 —
  https://dl.acm.org/doi/10.1145/3318464.3386134
- Corbett et al., *Spanner: Google's Globally-Distributed Database*, OSDI 2012 —
  https://research.google/pubs/pub39966/
- Kulkarni et al., *Logical Physical Clocks and Consistent Snapshots in Globally
  Distributed Databases* (Hybrid Logical Clocks), 2014 —
  https://cse.buffalo.edu/tech-reports/2014-04.pdf
- Ongaro & Ousterhout, *In Search of an Understandable Consensus Algorithm* (Raft),
  USENIX ATC 2014 — https://raft.github.io/
- Pebble (LSM key-value store) — https://github.com/cockroachdb/pebble
- Cockroach Labs engineering, *Serializable, Lockless, Distributed: Isolation in
  CockroachDB* —
  https://www.cockroachlabs.com/blog/serializable-lockless-distributed-isolation-cockroachdb/
- Berenson et al., *A Critique of ANSI SQL Isolation Levels*, SIGMOD 1995 —
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
