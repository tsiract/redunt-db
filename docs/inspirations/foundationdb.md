# FoundationDB — Research Note

> Scope: deep-dive requested by `PLAN.md` §3.7 and referenced by ADR-001..008 in
> `docs/plans/architecture/reduntdb-overview.md`. The purpose is to understand how a
> *transactional, ordered key-value foundation* can support higher-level abstractions,
> and to decide what ReduntDB should adopt, adapt, or avoid.

FoundationDB (FDB) is a distributed, ACID, ordered key-value store. Its defining
contribution is an **unbundled** transaction system: the roles that assign versions,
detect conflicts, and durably log mutations are separated from the roles that persist
data (storage servers). Everything a layer needs — transactions, indexing, structured
records — is built *on top of* the ordered KV primitive rather than inside the engine.

## 1. What problem it solves

FoundationDB solves the problem of providing **strictly serializable ACID transactions
across an arbitrarily sharded, horizontally scalable keyspace**, while keeping the
storage primitive minimal (an ordered map of byte-string keys to byte-string values).

The engineering problem it targets is the tension between:

- high write throughput via sharding and before-image logging (LSM-style batched commit), and
- strict serializability, which normally requires cross-node agreement and ordering.

FDB's answer is to **unbundle** transaction management from storage. A dedicated log
system serializes and durably orders mutations, conflict detection is performed by a
dedicated resolver tier, and storage servers asynchronously drain the log into a
persistent B-tree. This lets layers (record, relational, document) get strong
transactions "for free" over a simple KV API.

## 2. Fundamental data model

- A single, globally ordered **key-value map**: keys and values are opaque byte strings.
- Keys are ordered **lexicographically** (by unsigned byte comparison). All range
  operations, ordering, and sharding are defined on this byte order.
- There is no schema, no types, and no secondary index in the core engine. A **tuple
  layer** provides an order-preserving encoding of typed tuples (so that e.g.
  `(a, 1)` sorts before `(a, 2)`).
- The keyspace is conceptually one contiguous ordered range; physical sharding is an
  internal detail invisible to the API.
- Multi-version concurrency control means a key may have several versions, each tagged
  to a commit version (the "read version" mechanism).

This is the exact shape ReduntDB references in ADR-004: a canonical, **order-preserving
key encoding** is the shared contract between independent index structures.

## 3. Physical storage architecture

The architecture has three tiers:

1. **Transaction subsystem (the "log system" and its control roles).**
   - *Sequencer* (historically called *Master*) — a single logical role that assigns
     monotonically increasing commit versions.
   - *Proxies* — GRV (get-read-version) proxies serve read versions; commit proxies
     broker commits.
   - *Resolvers* — detect read-write and write-write conflicts within a sliding window
     of recently committed transactions.
   - *Transaction logs (TLogs)* — durable, replicated, **before-image** logs. A commit
     becomes durable once it is written to a quorum of TLog replicas.

2. **Storage servers (the data tier).** Each storage server owns one or more contiguous
   **key ranges** ("shards"). It continuously *pulls* mutation batches pushed/pulled
   from the TLogs, applies them to an in-memory multi-version structure, and writes them
   asynchronously to local persistent storage. This decouples commit latency (log write)
   from disk persistence (storage server write).

3. **Storage engine.** The default on-disk engine is a **copy-on-write B-tree** (the
   "ssd" engine), giving good range-read behavior and low read amplification. A
   `memory` engine exists for testing. The storage engine is itself pluggable, but the
   API it serves is always the ordered KV one.

The critical idea is **decoupling**: the log is the durability and ordering point; the
storage servers are eventually-consistent view materializers that can lag the log
without affecting correctness of the transaction system.

## 4. Indexing architecture

The core engine has **no secondary indexes**. Indexes are a *layer* concern:

- An index is just additional key-value pairs, maintained **transactionally** in the
  same transaction as the data write. Because the KV transaction is ACID, the index and
  the data cannot diverge.
- The Tuple Layer and, above it, the **Record Layer** provide structured records with
  typed fields, schema management, and secondary indexes built as ordered KV entries.
- Higher layers (SQL/relational layer, Document layer) are built over the Record Layer.

**Lesson for ReduntDB:** FDB demonstrates that a strong transactional KV primitive is a
sufficient foundation for independent, transactionally maintained indexes. ReduntDB's
ADR-004 ("indexes are independent storage structures maintained at commit time") is a
direct application of this idea — but ReduntDB makes indexes **first-class database
objects** rather than something each layer must hand-roll.

## 5. Transaction guarantees

- **Strict serializability / external consistency.** Committed transactions appear to
  execute in a single serial order that respects real time (a read observes every commit
  that completed before the read began).
- **Full ACID** with atomic commit across any set of keys, on any nodes, in one global
  transaction — no per-shard transaction protocol exposed to the client.
- **Optimistic concurrency control (OCC).** Transactions read at a snapshot (read
  version) and validate conflict ranges at commit. Conflicting transactions fail with a
  "not committed" result and must retry.
- **Hard limits** (documented, and important to avoid): transactions are bounded by a
  lifetime (on the order of seconds) and by size; keys and values are also size-bounded.
  These bounds exist precisely because the conflict-detection window is finite and the
  system does not keep fine-grained locks. Long or huge transactions are not supported.

## 6. Concurrency model

- Clients read at a consistent **read version** and buffer a local transaction.
- On commit, the client submits its read/write sets plus declared **conflict ranges**.
- The **resolver** checks the read set and write set against transactions committed
  within the (bounded) recent window. Write-write conflicts on overlapping keys, and
  read-write conflicts where a read key was written since the read version, cause abort.
- Resolution is sharded across multiple resolvers by key range, so conflict detection
  scales roughly with keyspace size rather than through one global lock.
- There are **no blocking locks** in the common path; contention manifests as aborts and
  retries rather than waits. This favors low-contention workloads and is hostile to
  hot-key, high-conflict workloads.

## 7. Distribution and replication model

- The keyspace is split into contiguous **key ranges**; each range is served by a
  **team** of storage servers storing replicas.
- Shim: the *data distribution* role continuously rebalances ranges across storage
  servers and re-replicates data after failures.
- The transaction subsystem roles (proxies, resolvers, logs, sequencer) are themselves
  replicated; the TLogs replicate commits to a configurable number of replicas, and
  configuration (replication factor, which roles run where) is coordinated through a
  **Paxos-based coordination service** run by a small set of *coordinator* processes.
- Failover: when the transaction subsystem fails, a **recovery** process runs — a new
  sequencer/role set is elected via the coordinators, and the system replays recent
  mutations from the logs so that storage servers converge on the latest committed
  version before accepting new commits.
- Redundancy is configurable (single/double/triple replica modes); there is no per-tenant
  or per-partition replication policy exposed to clients.

## 8. Consistency model

- **External / strict serializability** for transactions (the strongest common model).
- Storage servers may *physically* lag the log; reads at a given read version are still
  consistent because the read version pins a member of the MVCC version chain.
- There is **no tunable eventual consistency** in the core: consistency is not a knob.
  (Contrast: ReduntDB's ADR-006 deliberately exposes configurable consistency for
  *derived* data while keeping source data transactional.)

## 9. Known performance bottlenecks

- **High-contention / hot-key writes.** OCC aborts under write-write conflicts; workloads
  that repeatedly update the same keys degrade into retry storms. This is the single most
  cited FDB limitation.
- **The sequencer.** Version assignment is a single logical role; the design amortizes it
  with batching, but it remains a serialization point conceptually.
- **Fixed transaction limits.** The finite conflict window forces short, small
  transactions; there is no support for long-running or bulk transactions.
- **Large reads.** Range reads that materialize many values are bounded by page/size
  limits and require careful pagination.
- **Layer-side index cost.** Because indexing is not native, every index write is another
  KV mutation, amplifying transaction size and conflict ranges (this is exactly the write
  amplification ReduntDB must measure per ADR-004 and §7.3 of `PLAN.md`).

## 10. Which concepts ReduntDB should ADOPT (and why)

1. **Ordered key-value as the storage primitive.** It powers range scans, prefix scans,
   and composite indexes uniformly — directly relevant to ADR-004's `OrderedIndex`.
2. **A canonical order-preserving encoding.** FDB's Tuple Layer validates ReduntDB's plan
   to define a single order-preserving `IndexKey` shared by hash and ordered indexes.
3. **OCC + snapshot reads validated at commit.** Matches ADR-005 (MVCC snapshot version
   chains + optimistic validation) exactly; FDB is strong evidence this is practical.
4. **A separate durability/ordering log distinct from the data-write path.** ReduntDB's
   WAL (ADR-005) and the future per-partition Raft logs (ADR-007) echo FDB's
   log-first-then-materialize split.
5. **Independent, transactionally maintained indexes.** Confirms that indexes belong
   *outside* the record (ADR-004 / canonical principle #11).
6. **Separation of control plane from data plane.** ADR-007 already mandates this; FDB's
   split of coordination from storage is precedent.
7. **Explicit, documented transaction limits.** ReduntDB should state transaction-size
   and duration bounds rather than pretend they are unbounded.

## 11. Which concepts ReduntDB should AVOID (and why)

1. **Conflict detection being the only concurrency mechanism.** FDB tolerates hot rows
   poorly. ReduntDB should keep OCC as the default but reserve room for partitioning /
   bucketing (§8.3) to spread contention, and should measure abort rates honestly.
2. **No native/index-as-layer model.** ReduntDB is a *database*, not a KV layer host, so
   indexes must be first-class managed objects (ADR-004), not per-application code.
3. **A single global version-assignment role.** FDB's sequencer is centralized; ReduntDB's
   ADR-007 explicitly avoids a single global consensus group and prefers per-partition
   Raft groups.
4. **Unbounded complexity of the unbundled role graph.** FDB's many specialized roles
   (sequencer, proxies, resolvers, logs) give excellent scaling but high operational
   complexity. ReduntDB targets *low* operational complexity (canonical §1.2), so the
   Phase 1 design should remain a modular monolith (ADR-008).
5. **Forbidding tunable consistency entirely.** ReduntDB intentionally allows eventual /
   bounded-staleness consistency for derived projections (ADR-006), which FDB does not.

## How a transactional KV foundation supports higher-level abstractions

This is the central lesson of `PLAN.md` §3.7. FoundationDB shows a clean layering:

```
SQL / Document layer      (query, planning, schema)
        |
Record Layer              (typed records, schema, secondary indexes)
        |
Tuple Layer               (order-preserving typed encoding)
        |
Ordered KV + ACID txns    (the engine: ranges, MVCC, logs, resolvers)
```

The engine knows nothing about records, indexes, or SQL; it only guarantees that an
ordered set of KV mutations commits atomically and serially. Every higher abstraction —
a structured record, a secondary index, a join — is *derived* from that guarantee.

For ReduntDB this validates a parallel layering: a `StorageEngine` trait (ADR-001)
provides the durable ordered primitive; above it, independent indexes (ADR-004),
MVCC transactions (ADR-005), and the projection engine (ADR-006) are all pure
higher-level constructs. It also warns that if every index update is just another KV
mutation, write amplification is real and must be measured (§7.3, §12 of `PLAN.md`).

## Implications for ReduntDB

- **ADR-001:** FDB is not a candidate substrate for Phase 1 (it is a distributed C++
  cluster, far above our low-operational-complexity target and redb's embedded
  role). Its *ideas*, not its code, are the takeaway.
- **ADR-004:** Adopt the order-preserving key contract; keep indexes independent and
  commit-time maintained.
- **ADR-005:** Adopt snapshot reads + OCC validation at commit; document transaction
  limits explicitly and never claim guarantees beyond what is implemented.
- **ADR-006:** Reject FDB's no-tunable-consistency stance for *derived* data; ReduntDB
  keeps sources transactional and projections configurable.
- **ADR-007:** Adopt the control-plane / data-plane separation, but reject a single global
  version-assignment role in favor of per-partition Raft groups.
- **ADR-008:** Adopt the log-first / materialize-later split, but keep the node a modular
  monolith rather than FDB's many specialized processes.

## References

- Zhou, J. et al. *FoundationDB: A Distributed Unbundled Transactional Key Value Store.*
  SIGMOD 2021. https://www.foundationdb.org/files/fdb-paper.pdf
- FoundationDB documentation. https://apple.github.io/foundationdb/
- FoundationDB project site (Record Layer, layers overview). https://www.foundationdb.org/
- FoundationDB Record Layer (source). https://github.com/FoundationDB/fdb-record-layer
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm.*
  USENIX ATC 2014. https://raft.github.io/
