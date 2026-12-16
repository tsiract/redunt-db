# Redis — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8. This
> document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> Redis is included not as a data-model model (its key-value/data-structure surface is
> far from ReduntDB's flat records) but as a **concurrency and operational-simplicity
> reference**. The central question: *what is the performance consequence — positive and
> negative — of executing commands on a single thread per instance, and what does that
> teach about ADR-008 (shared-nothing, shard-per-core execution)?*

---

## 1. What problem it solves

Redis is an **in-memory data-structure server**. It provides very low, predictable
latency for a small set of latency-sensitive access patterns: caching, session storage,
leaderboards, counters, rate limiting, queues, and pub/sub. The problem it solves is:

- **Sub-millisecond, predictable response time** for point reads/writes and small
  data-structure operations, achieved by keeping the working set **in RAM** and avoiding
  disk on the hot path.
- **Rich server-side data structures** (lists, hashes, sets, sorted sets, streams, …)
  rather than only opaque blobs — pushing computation next to the data.
- **Operational simplicity**: a single small binary, a single-threaded execution core,
  no schema, and a simple text-oriented protocol.

It is explicitly **not** a durable system of record in the transactional-database sense:
durability is configurable and weaker than an ACID disk database. This is the key
divergence from ReduntDB, which must provide real transactions and durability (ADR-005).

---

## 2. Fundamental data model

- **Keyspace of byte-string keys mapped to typed values.** Each value is one of the
  built-in data structures. There is no schema, no tables, no relations, and no
  referential constraints.
- **Data structures** (the actual model):
  - *Strings* — the base type; arbitrary binary value (also used for counters via
    `INCR`/`DECR`, and bitmaps via bit operations, and HyperLogLog via a dedicated op).
  - *Lists* — doubly-linked list / quicklist of elements; `LPUSH`/`RPUSH`/`LRANGE`.
  - *Hashes* — field→value maps (a flat record-ish type; closest analog to a ReduntDB
    record, but with no ID, no schema, and no independent index).
  - *Sets* — unordered unique collections; optionally use an **intset** (compact sorted
    integer array) encoding for small integer sets.
  - *Sorted sets* — a mapping of member→score kept in order; implemented with a **skip
    list** plus a hash table, enabling rank/range queries in `O(log N)`.
  - *Streams* — an append-only log with consumer groups and IDs (used for eventing).
  - *Geospatial* — points stored inside a sorted set using a **geohash-encoded score**.
- **Keys are logical end-user strings**; the application owns naming, namespacing, and
  the mapping from domain objects to keys. There is no global record identity.
- **Databases** (numbered logical DBs, `SELECT n`) are flat namespaces within one
  instance; they are not isolated transactional schemas.

This is a deliberately **schema-free, application-shaped** model — like MongoDB, but even
farther from ReduntDB's flat-record-with-independent-indexes model (ADR-002/003/004),
because a Redis value carries no independent index representation and no version metadata.

---

## 3. Physical storage architecture

- **In-memory primary representation.** The dataset lives in RAM as the native data
  structures; this is the reason for Redis's latency characteristics.
- **Durability via two mechanisms, both optional/configurable:**
  - **RDB (Redis Database snapshot).** Point-in-time snapshot of the dataset to disk.
    Taken by **forking** the process; the child writes the snapshot while the parent
    keeps serving using **copy-on-write** pages. Configurable by save points
    (`save <seconds> <changes>`) or explicit `BGSAVE`.
  - **AOF (Append-Only File).** A log of the write commands (or rewritten equivalents)
    applied to the dataset. `fsync` policy is configurable: `always` (fsync every
    command), `everysec` (background fsync roughly once per second, the default), or
    `no` (let the OS decide). AOF **rewrite** compacts the log by producing a minimal
    set of commands that reconstructs current state, again via fork; modern Redis uses a
    **multi-part AOF** (a base file plus incremental files combined by a manifest).
- **Recovery.** On restart, Redis loads AOF (preferred, more complete) or RDB; AOF may
  be truncated if the tail is torn. RDB gives a coarser recovery point than a
  fine-grained WAL.
- **No MVCC on disk and no version chains.** Persistence exists to reconstruct the
  in-memory state, not to serve consistent historical snapshots. This is the opposite of
  ReduntDB's MVCC-with-`CommitTs` design (ADR-005).
- **Memory management.** Key eviction policies (`noeviction`, `allkeys-lru`,
  `allkeys-lfu`, `volatile-ttl`, …) choose what to drop under a `maxmemory` limit;
  `maxmemory-policy` is central to cache behavior. Expiration uses both **lazy**
  (on access) and **active** (background sampling) expiration.

---

## 4. Indexing architecture

- **There is no general secondary-index subsystem.** Access paths are dictated by the
  key namespace and the intrinsic structure of each value type:
  - *Sorted sets* are the main "index-like" structure: a skip list ordered by score gives
    range/rank access (`ZRANGEBYSCORE`, `ZRANGEBYLEX`), and a companion hash table gives
    `O(1)` member lookup.
  - *Hash field lookup* and *set membership* are the other intrinsic ordered/hashed
    lookups.
  - Several modules layers add real secondary indexes (e.g. RediSearch), but those live
    in the **module system**, not in core.
- **Consequence:** an application that needs an index must build and maintain it by hand
  (e.g. a sorted set per access path), including keeping it consistent on every write.
  This manual-index burden is exactly the pain ReduntDB's **independent indexes**
  (ADR-004) are meant to remove.
- There is nothing analogous to a cost-based planner: the client chooses the key/structure
  that yields the access path. Redis is a *toolkit*, not a query engine.

---

## 5. Transaction guarantees

- **`MULTI`/`EXEC`** groups commands so they execute *without interleaving* with other
  clients: the queued commands run as one **atomic block** because command execution is
  single-threaded. Crucially, **there is no rollback** — if a command fails at runtime,
  the rest still execute; `MULTI` provides *atomicity of execution*, not *atomicity of
  effect* in the ACID sense.
- **`WATCH`** provides **optimistic concurrency (check-and-set)**: a watched key that is
  modified causes `EXEC` to abort. This is a CAS primitive, not snapshot isolation.
- **No isolation levels, no serializable snapshot, no multi-key rollback, no durability
  coupling to the transaction.** Durability is a separate AOF/`fsync` concern.
- This is a **deliberately weaker** transactional model than ReduntDB's target
  (snapshot isolation with MVCC and WAL, ADR-005). Redis demonstrates that
  "atomic single-threaded execution" solves a narrower problem than "database
  transactions" — an important distinction ReduntDB must not blur.

---

## 6. Concurrency model

- **Single-threaded command execution.** All client commands are executed by one main
  thread per Redis instance. Because only one command runs at a time, every single
  command is atomic, and the data structures need **no locks**.
- **Event loop.** The main loop (the `ae` event library) is an event-driven reactor over
  an OS readiness mechanism (epoll/kqueue/select). It handles **file events** (socket
  readable/writable) and **time events** (e.g. `serverCron` for expiry, resizing). The
  loop ingests commands, executes them, and writes replies — cooperatively, never
  blocking on I/O.
- **I/O threads (modern Redis).** Threads are used to parallelize *reading and parsing*
  requests and *writing* replies at the socket layer, but **command execution remains
  single-threaded** — the logical model is unchanged.
- **Background threads / processes** handle eviction (lazy-free), `fsync`, and
  fork-based snapshotting, off the command path.
- **Scaling across cores** is achieved not by threads but by running **multiple
  instances** (optionally in one process, "Redis Cluster mode") and sharding keys
  across them. This is a forerunner of the shard-per-core idea (ADR-008) — but applied
  at the *instance* boundary rather than as a first-class internal execution model.

### Why single-threaded simplicity matters

The absence of locks, lock ordering, lock contention, cache-line bouncing, and
concurrent-mutation bugs makes Redis behavior **predictable and easy to reason about**:
every command is atomic; there are no latent data races in the data structures; latency
is dominated by the command's own work, not by contention. The cost is equally clear:
**one core per instance** bounds throughput, and any long-running command (an `O(N)`
operation over a big key, a slow Lua script) **blocks all other clients** on that
instance. Single-threaded simplicity is a great default for predictable low-latency
workloads and a poor fit for CPU-parallel throughput. ReduntDB adopts the *principle*
(ownership without shared mutable state) but not the *single-core ceiling*.

---

## 7. Distribution and replication model

- **Replication.** Master→replica, **asynchronous by default**. A replica connects,
  performs an initial **full sync** (the master snapshots to RDB and streams it), then
  receives a continuous stream of write commands. **Partial resynchronization** (`PSYNC`)
  avoids a full resync after a brief disconnect by resuming from a replication offset
  backed by an in-memory **replication backlog** keyed by a replication ID. Replication
  is command-stream based, not a consensus log.
- **`WAIT`.** Blocks the current client until a specified number of replicas acknowledge
  the writes so far — an *optional, on-demand* durability/synchrony knob. It is
  best-effort and does not convert Redis into a consensus system.
- **Failover.** Two mechanisms: **Sentinel** (external monitors that detect failure and
  promote a replica) and **Redis Cluster** (built-in). Neither is a Raft-style
  per-partition consensus; failover risks losing the last asynchronous writes.
- **Redis Cluster.**
  - The keyspace is partitioned into a **fixed 16384 hash slots**. A key maps to a slot
    by `CRC16(key) mod 16384` (or to a single slot via hash tags `{...}` for co-location).
  - Each primary owns a set of slots; replicas shadow their primary. Nodes gossip over a
    **cluster bus** to maintain the slot→node map.
  - Clients are **redirected**: `MOVED` for a slot owned elsewhere; `ASK` during a slot
    migration for keys not yet moved.
  - **Resharding** moves individual slots between nodes by migrating keys then reassigning
    ownership. There is no automatic rebalancing comparable to a fixed-virtual-partition
    planner; operational control is coarse and hot slots are a known hazard.

---

## 8. Consistency model

- **Single-instance reads see the latest write immediately** (single-threaded execution),
  i.e. read-your-writes within one instance for a connected client.
- **Across replication: eventual consistency by default.** A replica may lag its master;
  reads from a replica may be stale. `WAIT` gives only a *best-effort* strong-ish read on
  the master side for the writes it has issued.
- **Cluster: no cross-slot transactions and no global consistency.** `MULTI`/`EXEC` is
  limited to keys in one slot; there is no linearizable global ordering.
- **Keyspace notifications** (see below) are **fire-and-forget pub/sub**, explicitly
  *at-most-once* (a consumer disconnected at the moment of a notification misses it),
  and offline consumers receive nothing.

---

## 9. Known performance bottlenecks

- **Single command-execution thread.** Throughput is capped by one core; a single slow
  command or script **blocks the whole instance** (head-of-line blocking).
- **Big keys / `O(N)` operations.** `KEYS`, `SMEMBERS` on huge sets, `SORT`, large `HGETALL`
  can stall the server for many milliseconds.
- **Fork cost for RDB/AOF rewrite.** Copy-on-write page-table setup and memory pressure
  under heavy writes cause latency spikes proportional to dataset size and write rate.
- **Memory-bound dataset.** The working set must fit RAM; scaling beyond it means
  sharding or eviction. Disk is not a first-class random-access tier in the classic model.
- **Full resync cost.** A replicating replica that cannot partially resync forces a full
  RDB transfer, costing bandwidth and master CPU.
- **Cluster resharding / hot slots.** Slot migration moves data and creates `ASK`/`MOVED`
  churn; skew concentrates load on a few nodes.
- **Persistence-defeats-cache tension.** Turning on `appendfsync always` trades latency
  for durability, undermining the very reason to use Redis.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **Ownership-based execution without shared mutable state.** Redis's single-threaded
  correctness argument ("no locks, therefore predictable") is the same intuition behind
  **shard-per-core, shared-nothing** (ADR-008) — ReduntDB scales it across cores instead
  of capping at one.
- **Event-loop / readiness-based I/O.** A reactor over epoll/kqueue for socket I/O
  (not for storage execution) matches ReduntDB's rule that async is confined to
  network/IO/coordination (ADR-008).
- **Snapshot + log durability pattern.** The RDB/AOF split — periodic compact snapshot
  plus an incremental log — is a proven durability design; ReduntDB's WAL (ADR-005) is
  the log half, and checkpointing/compaction is the snapshot half.
- **`WAIT`-style, on-demand durability knobs.** Making *how durable* a write is an
  explicit choice (not an assumption) matches ReduntDB's "explicit, inspectable
  contract" stance (overview §3.3) and the ACID-honesty rule (PLAN.md §11).
- **Optimistic check-and-set (`WATCH`).** A concrete precedent for optimistic
  concurrency control on commit (ADR-005).
- **Streams with consumer groups.** A durable, resumable, ordered event log with
  acknowledgement is conceptually the same shape as the **change-event feed** feeding
  ReduntDB projections (ADR-006).
- **Keyspace notification as a change signal.** The idea of emitting structured change
  events on writes (rather than polling) validates the commit-log→change-event design,
  while ReduntDB should make it *durable and ordered* (unlike Redis pub/sub).
- **Fork-free background work.** Redis's use of background threads for `fsync`/eviction
  is a reminder to keep maintenance off the hot path — ReduntDB's ASYNC/DEFERRED
  projection workers (ADR-006) follow this principle.

---

## 11. Concepts ReduntDB should AVOID (and why)

- **Single execution thread per instance as the concurrency model.** It caps I/O
  parallelism and makes slow commands a global stall. ReduntDB must use a shard per core
  (ADR-008), not one shared command thread.
- **In-memory-only-primary with best-effort persistence.** Redis is not a system of
  record; ReduntDB requires durable, ACID, MVCC storage (ADR-001/005).
- **`MULTI`/`EXEC` without rollback as "transactions."** Atomic execution ≠ atomic
  effect. ReduntDB must provide real snapshot isolation with conflict abort/retry
  (ADR-005), not a no-rollback command batch.
- **No general secondary indexes.** Forcing applications to hand-maintain indexes in
  sorted sets is precisely the burden ADR-004 removes; ReduntDB keeps indexes as
  first-class independent structures.
- **`CRC16(key) mod 16384` slot assignment tied to a fixed slot count with coarse
  resharding.** ReduntDB's **virtual-partition + partition-map** design (ADR-007)
  decouples routing from topology and moves the minimum data; Redis's slot model is the
  cautionary "hash into a fixed ring, then shuffle keys" pattern.
- **Command-stream replication without per-partition consensus.** Async master/replica
  risks losing acknowledged writes on failover. ReduntDB plans **per-partition Raft**
  (ADR-007).
- **At-most-once pub/sub for change delivery.** Keyspace notifications drop events; a
  projection pipeline needs at-least-once, ordered, resumable delivery (ADR-006).
- **Big-key `O(N)` commands on the critical path.** ReduntDB should bound work per
  operation and surface large child collections via query-backed fields (PLAN.md §5.3C/D).

---

## Feature-by-feature analysis

| Mechanism | What it is | Verdict | Rationale for ReduntDB |
|-----------|------------|---------|------------------------|
| In-memory data structures | Lists, hashes, sets, sorted sets, streams living in RAM | **Adapt** | Keep data resident where useful, but ReduntDB is durable-first (ADR-001); in-memory must be a cache over persisted records, not the record itself. Ordered-set/skip-list ideas inspire `OrderedIndex` (ADR-004). |
| Single-threaded command execution (per shard) | One command at a time, no locks | **Adapt** | The *no-shared-state* insight is right (ADR-008), but ReduntDB runs one shard **per core** and executes locally, not one global thread. Reject the single-core ceiling; keep the lock-free discipline. |
| Event loop | Readiness-based reactor for socket I/O | **Adopt** | A reactor for network/IO is exactly the synchronous-execution + async-I/O split (ADR-008). |
| RDB/AOF persistence | Fork snapshot + append-only command log | **Adapt** | Adopt the snapshot+log *pattern* (checkpoint + WAL, ADR-005); avoid fork-based copy-on-write and command-level logs in favor of a byte-level, CRC-framed WAL (ADR-001/005). |
| RESP protocol | Simple typed request/response wire format | **Adapt** | A small, typed, human-inspectable protocol is attractive for a native ReduntDB protocol; do not inherit RESP's command-stream assumptions. |
| Redis Cluster hash slots + resharding | 16384 slots, `CRC16 mod 16384`, `MOVED`/`ASK` | **Avoid** | Fixed-slot hash routing with key-shuffle resharding is what ADR-007's virtual partitions + epochs improve upon; adopt the *redirect* idea only as an addressing detail. |
| Replication + `WAIT` | Async master/replica, optional ack barrier | **Adapt** | Keep the *explicit durability knob* spirit; replace command-stream async replication with per-partition Raft (ADR-007) and treat `WAIT`-like acking as a read/write-concern surface (ADR-005). |
| Lua scripting | Server-side atomic scripts (blocking) | **Adapt** | Atomic server-side logic is useful, but blocking the shard is unacceptable; prefer bounded, cancellable, timeout-guarded execution off the storage hot path. |
| Keyspace notifications | Pub/sub on key events (at-most-once) | **Adapt** | Adopt the *change-event* idea as a durable, ordered, resumable feed (ADR-006); avoid at-most-once pub/sub semantics. |
| Module system | Loadable extensions adding types/commands | **Adapt** | The `Index`/`StorageEngine` traits (ADR-001/004) are ReduntDB's extension surface; keep it in-process and typed, not a separate ABI plugin ecosystem in Phase 0. |

---

## Implications for ReduntDB

- **ADR-008 (Concurrency):** Redis is the clearest argument *for* lock-free, owner-executed
  state and *against* a single shared execution thread. ReduntDB should take the
  "no shared mutable state ⇒ predictable" property and extend it to **shard-per-core**,
  using an event loop for I/O only.
- **ADR-007 (Partitioning):** Redis Cluster's `CRC16 mod 16384` slot model is the concrete
  anti-pattern ADR-007 is designed to avoid — routing must be decoupled from node count
  and resharding must move the minimum data with epoch fencing.
- **ADR-005 (Transactions):** `MULTI`/`EXEC`/`WATCH` shows that "atomic" and
  "transactional" are different guarantees. ReduntDB must provide real snapshot isolation
  with rollback/retry, and treat durability (`WAIT`-like) as an explicit concern.
- **ADR-006 (Projection engine):** Redis Streams + keyspace notifications validate the
  change-event shape, but ReduntDB must make the feed durable, ordered, resumable, and
  at-least-once — not fire-and-forget pub/sub.
- **ADR-001/004 (Storage/indexes):** Redis has no durable record store and no secondary
  indexes; it is a reminder that Redis-like simplicity comes at the cost of the exact
  guarantees and first-class indexes ReduntDB requires.

---

## References

- Redis documentation (official): https://redis.io/docs/latest/
- Redis persistence (RDB, AOF, multi-part AOF): https://redis.io/docs/latest/operate/oss_and_stack/management/persistence/
- Redis replication and `WAIT`: https://redis.io/docs/latest/operate/oss_and_stack/management/replication/
- Redis Cluster specification (hash slots, redirection, resharding): https://redis.io/docs/latest/operate/oss_and_stack/reference/cluster-spec/
- Redis transactions (`MULTI`/`EXEC`/`WATCH`): https://redis.io/docs/latest/develop/interact/transactions/
- Redis scripting (`EVAL`, functions): https://redis.io/docs/latest/develop/interact/programmability/
- Keyspace notifications: https://redis.io/docs/latest/develop/use/keyspace-notifications/
- Redis event library / single-threaded model (source): https://github.com/redis/redis
- RESP protocol specification: https://redis.io/docs/latest/develop/reference/protocol-spec/
- Redis modules API: https://redis.io/docs/latest/develop/reference/modules/
