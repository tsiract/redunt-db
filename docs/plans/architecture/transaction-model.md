# ReduntDB — Transaction Model (ADR-005)

> Phase 0 architecture specification for ReduntDB. This document specifies the transaction
> subsystem and implements **ADR-005** (MVCC snapshot version chains + WAL + optimistic
> concurrency control → snapshot isolation; single node first; distributed transactions
> deferred). It must remain consistent with the canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008) and with `PLAN.md` §6 and
> §13. Where this document disagrees with the overview, the overview wins.

**Legend.** Statements are tagged so fact, belief, and position are never confused:

- `[Fact]` — grounded in the canonical overview, the `docs/inspirations/*` notes, or a named
  external source.
- `[Assumption]` — believed but not yet validated by a Phase 0 experiment.
- `[Recommendation]` — the design position this document takes.

Each decision block follows `PLAN.md` §13 and carries all nine required elements (problem,
candidates, advantages, disadvantages, performance implications, operational implications,
recommendation, confidence, final/provisional status).

---

## 1. Problem statement

`[Fact]` ReduntDB must provide **transactional, durable, atomic** operations on authoritative
source records **without** forcing relational modeling, foreign keys, or normalization
(canonical §1, `PLAN.md` §6). Derived projections may be updated asynchronously with an
explicit consistency contract, but source writes must be correct.

The transaction subsystem must therefore deliver:

1. A **consistent snapshot** view for readers (no read/write blocking).
2. **Atomic** commit of a set of record and index mutations.
3. **Durability** and crash recovery without silently losing acknowledged commits.
4. A **conflict** story that is honest about aborts and retries.
5. **No global coordination** on the ordinary write path (canonical §3.5, ADR-007).

`[Fact]` The Phase 0 scope is deliberately narrow: snapshot isolation on **one node** first;
serializable isolation and distributed transactions are explicitly **deferred** (ADR-005,
`PLAN.md` §14).

## 2. Decision TXN-1 — MVCC snapshot version chains tagged by `CommitTs`

- **Problem.** Concurrent readers and writers must not block each other, and a reader must see
  a stable, consistent set of record versions for the duration of its transaction.
- **Candidates.**
  (a) Two-phase locking with readers taking (shared) locks.
  (b) In-heap versioning like PostgreSQL's `xmin`/`xmax` tuple versions + vacuum.
  (c) **MVCC snapshot version chains** tagged by a commit timestamp, with tombstones for deletes,
  layered above the storage substrate.
- **Advantages.** (c) Readers never block writers and vice versa; a snapshot is pinned to one
  `CommitTs` and reads the newest version `<= CommitTs` in each chain. `[Fact]` This mirrors
  FoundationDB's read-version pinning and TiKV's `key||timestamp` MVCC encoding
  (`docs/inspirations/foundationdb.md` §5, `docs/inspirations/tikv.md` §2). Version chains are
  substrate-independent (ADR-001) and avoid PostgreSQL's in-heap bloat + separate vacuum
  subsystem (`docs/inspirations/postgresql.md` §11).
- **Disadvantages.** (c) Old versions accumulate until safe to reclaim (needs a GC horizon);
  per-read chain traversal adds work for hot keys; long-running snapshots pin old versions.
- **Performance implications.** `[Assumption]` A read is O(chain length) but typically O(1)
  because the newest visible version is first; writes append rather than overwrite, which suits
  an append-friendly substrate. Garbage collection is deferred and bounded by the oldest live
  snapshot (an "xmin horizon" analog).
- **Operational implications.** Must expose the oldest pinned `CommitTs` (GC horizon) and a
  reclamation process; a stuck long-running snapshot delays reclamation and grows version
  storage. `[Recommendation]` Applies MVCC at the **logical record layer** so the substrate
  (ADR-001) does not need to know the model.
- **Recommendation.** Adopt **(c)**.
- **Confidence.** High. `[Fact]` MVCC snapshot chains are the canonical choice (ADR-005) and are
  validated at scale by FDB/TiKV.
- **Status.** **Provisional** (Phase 0); GC policy is validated in Exp.3.

### 2.1 Version chain shape

```
Record id = R (UUIDv7, ADR-002)

R.chain:  [ v1:CommitTs=100 ][ v2:CommitTs=140 ][ v3:CommitTs=190:tombstone ]

Read at CommitTs = 170  -> newest version with CommitTs <= 170  => v2
Read at CommitTs = 200  -> newest version <= 200               => tombstone => R absent
```

`[Fact]` A delete writes a **tombstone** version rather than physically removing bytes; the
version is physically reclaimed later once no live snapshot needs it (ScyllaDB-style tombstones
are the cautionary precedent for tombstone accumulation — `docs/inspirations/scylladb.md` §9).

## 3. Decision TXN-2 — WAL: length-prefixed, CRC-protected frames; torn-tail recovery

- **Problem.** Commits must be durable and recoverable after an arbitrary crash, including a
  crash mid-write that leaves a partially written record at the log tail.
- **Candidates.**
  (a) Rely solely on the storage engine's own durability (redb's WAL, ADR-001).
  (b) A ReduntDB-managed WAL of **length-prefixed, CRC-protected frames** ahead of data writes.
  (c) Unframed append-only log.
- **Advantages.** (b) One recovery mechanism covers records **and** indexes (IDX-4 commits them
  atomically); the frame's length prefix + CRC makes a partial tail detectable and truncatable
  so recovery stops at the last intact frame. `[Fact]` PostgreSQL's WAL + torn-page handling and
  redb's committed-root model are precedents (`docs/inspirations/postgresql.md` §3). (a) alone does
  not cover ReduntDB-managed index/commit-log semantics we need for projections.
- **Disadvantages.** (b) Redundant with redb's internal WAL in the Phase 1 substrate (double
  logging) unless carefully layered; more code to get right; CRC computation per frame costs CPU.
- **Performance implications.** `[Assumption]` Sequential frame appends are cheap and groupable;
  `fsync` policy (per commit vs batched) is the dominant latency lever. CRC and framing overhead
  is small relative to disk write.
- **Operational implications.** A documented on-disk frame format is a compatibility contract;
  recovery must be deterministic and must never interpret a torn tail as a valid commit.
- **Recommendation.** Adopt **(b)**, and define the ReduntDB frame **above** the substrate's
  durability so the logical commit log (which the projection engine consumes, ADR-006) is
  ReduntDB-owned. `[Assumption]` Where redb already guarantees the write, the ReduntDB log may be
  a lightweight commit-change stream rather than a full redo log; this layering is an Exp.3
  decision.
- **Confidence.** Medium-High. `[Fact]` Frame/recovery design is standard; `[Assumption]` the
  exact split of responsibility vs redb is not yet fixed.
- **Status.** **Provisional** (Phase 0).

### 3.1 Frame layout and torn-tail rule

```
WAL frame:  [ length:u32 ][ crc32(payload) ][ payload bytes ][ commit marker ]

Recovery scan:
  while a full frame (length + crc + payload) is present and CRC matches:
      apply frame
  on first short read or CRC mismatch at the tail:
      TRUNCATE at the last valid frame boundary; do NOT apply the partial frame
```

`[Fact]` The rule is: a frame is valid only if its declared length is fully present **and** its
CRC matches. Anything else at the tail is a torn write and is discarded, so recovery never
half-applies a commit.

## 4. Decision TXN-3 — Optimistic concurrency control (read-set validation at commit)

- **Problem.** Writers that touch overlapping records must not both succeed silently; without
  blocking locks, conflicting transactions must be detected and one must retry.
- **Candidates.**
  (a) Pessimistic locking (acquire locks on write).
  (b) **Optimistic**: read at a snapshot, buffer writes, and **validate the read-set/write-set at
  commit** against transactions committed since the snapshot; conflicting commits **abort** and
  the client **retries**.
  (c) Hybrid (optimistic default, pessimistic for known-hot keys, as TiKV offers).
- **Advantages.** (b) No blocking in the common path; reads are free and concurrent; matches
  ADR-005 exactly and is the FoundationDB model (`docs/inspirations/foundationdb.md` §5–6). Great for
  low-contention workloads. (c) mitigates (b)'s weakness under contention.
- **Disadvantages.** (b) **Hostile to hot keys**: repeated write-write conflicts cause abort/
  retry storms. `[Fact]` This is FoundationDB's single most cited limitation.
- **Performance implications.** `[Assumption]` Throughput is excellent at low conflict; under
  high conflict, useful throughput collapses into wasted retries. Conflict rate is the key
  metric to measure (Exp.3/Exp.6).
- **Operational implications.** Applications must implement retry loops; the system must expose
  conflict/abort rates; hot-key workloads need partitioning/bucketing (ADR-007, `PLAN.md` §8.3)
  rather than a global lock.
- **Recommendation.** Adopt **(b)** as the default. Reserve a future **(c)** pessimistic path for
  measured hot keys, but **do not** build it in Phase 0. Explicitly document that the default is
  abort-and-retry.
- **Confidence.** High for the default choice; the adequacy under contention is unmeasured.
- **Status.** **Provisional** (Phase 0).

## 5. Decision TXN-4 — Transaction scopes (`PLAN.md` §6.1)

- **Problem.** Where a transaction's mutations live determines its cost and guarantees.
  `[Fact]` "Do not assume all transaction scopes have equal performance or guarantees"
  (`PLAN.md` §6.1).
- **Candidates.** The five scopes below, from cheapest-local to most-expensive-distributed.
- **Advantages / Disadvantages / cost** are enumerated per scope in the table.
- **Performance implications.** Cost rises sharply as coordination moves from intra-process to
  inter-node; distributed commit adds round trips and a coordinator.
- **Operational implications.** The fast path must be the common case; distributed scopes must be
  explicit and measured, never implicit.
- **Recommendation.** Adopt the tiered model: **local scopes are Phase 0; multi-node and
  cross-shard scopes are deferred.**
- **Confidence.** High for scopes 1–3; the distributed tiers are design-only.
- **Status.** Scopes 1–3 **Phase 0**; scopes 4–5 **deferred** (§11, ADR-005).

| # | Scope | Phase | Cost | Guarantees | Notes |
|---|-------|-------|------|------------|-------|
| 1 | Single-record | **Phase 0** | Lowest | Atomicity + durability for one record; SI trivial | Just a version + WAL frame |
| 2 | Multi-record, one partition | **Phase 0** | Low | Full local SI, atomic, durable | The intended fast path; no network |
| 3 | Multi-partition, same node | **Phase 0** | Low–Medium | Local SI across partitions; atomic on one node | Same process; still no distributed commit |
| 4 | Multi-node | Deferred | High | Requires distributed commit protocol | Cross-node atomicity; not Phase 0 |
| 5 | Cross-shard distributed | Deferred | Highest | 2PC/consensus; extra latency, locks, coordinator | `PLAN.md` §14 forbids implementing before local validation |

`[Fact]` TiKV's evidence: cross-Region 2PC costs extra round trips and lock contention, far more
than a single-Region commit (`docs/inspirations/tikv.md` §9). ReduntDB keeps the distributed scope
out of the default path (§6.3).

## 6. Decision TXN-5 — Projection consistency interaction (`PLAN.md` §6.2)

- **Problem.** A source transaction may be committed while a derived projection is behind
  (ASYNC/DEFERRED, ADR-006). The database must be explicit about what a reader actually sees and
  must **never report a projection as current when it is stale** (canonical §3.3).
- **Candidates.** A set of named read consistency modes, applied per read, over the same
  underlying snapshot + lag metadata.
- **Advantages / Disadvantages / Performance / Ops** are enumerated in the modes table below.
- **Recommendation.** Adopt the explicit consistency contract below; require freshness to be
  **inspectable**, never assumed.
- **Confidence.** Medium-High (design); the monitoring surface is a Phase 0 Exp.4 target.
- **Status.** **Provisional** (Phase 0).

### 6.1 Source vs projection states (must never be conflated)

| State | Meaning | Distinguishable because |
|-------|---------|-------------------------|
| Source **not committed** | Transaction aborted or never committed | No commit marker in WAL; record version absent |
| Source **committed** | Durable commit exists for the record version | Commit marker present for that `CommitTs` |
| Projection **pending** | Source committed; derived update not yet applied | Projection's applied commit < source commit; pending count > 0 |
| Projection **failed** | Derived update errored and needs recovery | Failed-update count > 0; retry/backfill required |

`[Fact]` The projection pipeline is: source commit → WAL/commit log → change event → dependency
registry → affected projection resolver → incremental update → projection indexes updated
(canonical §3.3). A crash between any two stages is recoverable by resuming from the last applied
source position (Materialize's "recover by reconstitution" — `docs/inspirations/materialize.md` §7).

### 6.2 Inspectable freshness metadata

`[Recommendation]` Every projection exposes, at minimum: **last applied source commit**,
**projection version**, **last successful sync time**, **pending changes**, **sync lag**, and
**failed-update count** (`PLAN.md` §5.5). A read may then be *version-aware*: it can request at
least a given freshness and be told whether that freshness is met rather than silently getting
stale data.

### 6.3 Read consistency modes

| Mode | Guarantee | Cost | When appropriate |
|------|-----------|------|------------------|
| **Strong** | Projection reflects all source commits up to read time | Highest (forces catch-up / atomic path) | Correctness-critical reads |
| **Read-your-writes** | A session observes its own prior committed writes | Low with session `CommitTs` carry-forward | Interactive apps (MongoDB causal-session precedent) |
| **Snapshot** | All reads at one pinned `CommitTs`; mutually consistent | Low (pin a version) | Multi-get consistency within a transaction |
| **Bounded staleness** | Projection lag ≤ a stated bound | Medium (may wait or be told) | Dashboards with tolerable lag |
| **Version-aware** | Caller supplies/learns the exact projection version | Low | Caches, replication, idempotent reprocessing |
| **Eventual** | No freshness claim; whatever is currently materialized | Lowest | Analytics on derived data, explicitly tolerant |

`[Fact]` These modes mirror MongoDB's read/write concern and Materialize's `AS OF`/frontier
semantics — an explicit, named freshness choice rather than a silent one
(`docs/inspirations/mongodb.md` §5/§8, `docs/inspirations/materialize.md` §8).

### 6.4 Interaction rules (source transaction ↔ projections)

- `[Recommendation]` **ATOMIC** projections share the source transaction boundary, so they are
  updated iff the source commits (no pending window).
- `[Recommendation]` **ASYNC/DEFERRED** projections run **off** the commit log, never inside the
  write path; a source commit never blocks on a projection update.
- `[Recommendation]` A failed projection update must be retried idempotently and must never
  corrupt projection state; if retries exhaust, the projection is marked failed and readable
  only under a mode that tolerates it (or not at all under Strong).

## 7. Decision TXN-6 — Avoid unnecessary distributed coordination (`PLAN.md` §6.3)

- **Problem.** Distributed coordination is the most expensive correctness mechanism; putting it
  on the ordinary write path destroys latency and availability.
- **Candidates.**
  (a) Coordinate every write through a global orderer/lock manager.
  (b) **Prefer local transactions**; colocate related records so most transactions stay within a
  partition; make cross-partition operations explicit and measured; **no global locks**.
- **Advantages.** (b) Keeps the common write path a local commit (scopes 1–3, §5); matches
  ADR-007's separate control/data planes and ADR-008's shard-per-core locality; avoids a TiKV/PD-
  style central TSO in the write path (`docs/inspirations/tikv.md` §11).
- **Disadvantages.** (b) Requires a colocation strategy (`PLAN.md` §8.4) and acceptance that some
  transactions become cross-node (deferred). Related records must share a partition key, subject
  to hotspot/bucketing limits.
- **Performance implications.** `[Assumption]` Local commits avoid network round trips entirely,
  the single largest win for write latency and throughput.
- **Operational implications.** Control-plane changes (placement, epochs, ADR-007) must not block
  data-plane writes; ownership epochs/fencing tokens guard migration, not ordinary writes.
- **Recommendation.** Adopt **(b)**: colocate by shared logical partition key, keep the ordinary
  path local, and treat cross-partition work as explicit and measured.
- **Confidence.** High. `[Fact]` Mandated by canonical §3.5 and ADR-008.
- **Status.** **Provisional** (Phase 0).

## 8. Decision TXN-7 — Guarantee-documentation rule

- **Problem.** `[Fact]` `PLAN.md` §11 Exp.3 and canonical §3.2 forbid claiming ACID from a simple
  successful write test. Overclaiming guarantees is a correctness hazard.
- **Candidates.**
  (a) Market-style "ACID" blanket claim.
  (b) An **explicit, itemized guarantee ledger**: exactly which guarantees are provided and which
  are missing, per scope and per projection mode.
- **Advantages.** (b) Prevents silent correctness assumptions; makes gaps visible to users and to
  the Phase 1 roadmap; supports honest benchmarking (§12.3).
- **Disadvantages.** (b) Requires maintaining the ledger as the system evolves; some readers find
  "here is what we do not guarantee" less comfortable than a badge.
- **Performance implications.** None direct; it forces honest reporting of what sacrifices (e.g.
  no serializability) were made for throughput.
- **Operational implications.** Every prototype and release states its guarantee coverage; a
  guarantee is claimed only when a test demonstrates it **and** the failure modes around it are
  understood.
- **Recommendation.** Adopt **(b)** as a standing rule for all ReduntDB documentation.
- **Confidence.** High. `[Fact]` Directly required by ADR-005 and `PLAN.md` §11/§12.
- **Status.** **Final (rule)**; the ledger below is **provisional** until measured.

### 8.1 Phase 0 guarantee ledger (provisional)

| Guarantee | Source records (scopes 1–3) | ATOMIC projection | ASYNC/DEFERRED projection |
|-----------|-----------------------------|-------------------|---------------------------|
| Atomicity | **Provided** | **Provided** (shared txn) | Not provided (independent update) |
| Durability | **Provided** (WAL + fsync) | **Provided** | Eventually, with lag |
| Consistency (isolation) | **Snapshot isolation** | SI | Explicit modes only (§6.3) |
| **Serializability** | **NOT provided** (deferred) | NOT provided | NOT provided |
| Read-your-writes | Provided within session | Provided | Provided only with session carry-forward |
| Distributed atomic commit | **NOT provided** (deferred) | NOT applicable | NOT applicable |
| Multi-node isolation | **NOT provided** (deferred) | NOT applicable | NOT applicable |
| Projection freshness | Real-time | Atomic | **Lag by design; must be inspected** |

## 9. Open questions (provisional items)

- `[Assumption]` Exact GC horizon policy and version reclamation cadence (Exp.3).
- `[Assumption]` Responsibility split between the ReduntDB commit log and redb's internal WAL (§3).
- `[Assumption]` Conflict-detection window bounds and any transaction size/lifetime limits to
  document explicitly (FDB/TiKV precedent — `docs/inspirations/foundationdb.md` §5).
- `[Assumption]` Whether same-node multi-partition commits (scope 3) share one local WAL frame
  group or several (Exp.3).

## 10. References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` (ADR-005, ADR-006, ADR-007; canonical).
- ReduntDB `docs/inspirations/foundationdb.md` (§5 OCC, §6 concurrency, §9 hot-key limits).
- ReduntDB `docs/inspirations/tikv.md` (§5 Percolator 2PC/MVCC, §9 cross-Region cost).
- ReduntDB `docs/inspirations/postgresql.md` (§5 MVCC/SSI, §3 WAL/checkpointing, §11 bloat/vacuum).
- ReduntDB `docs/inspirations/materialize.md` (§7 recovery by reconstitution, §8 frontiers/`AS OF`).
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Kung, H. T., Robinson, J. T. *On Optimistic Methods for Concurrency Control.* ACM TODS 1981.
- Cahill, M., Röhm, U., Fekete, A. *Serializable Isolation for Snapshot Databases.* ACM TODS 2009.
- Ports, D. R. K., Grittner, K. *Serializable Snapshot Isolation in PostgreSQL.* VLDB 2012.
- Mohan, C. et al. *ARIES: A Transaction Recovery Method Supporting Fine-Granularity Locking
  and Partial Rollbacks Using Write-Ahead Logging.* ACM TODS 1992.
- Gray, J., Reuter, A. *Transaction Processing: Concepts and Techniques.* Morgan Kaufmann, 1993.
- Peng, D., Dabek, F. *Large-scale Incremental Processing Using Distributed Transactions and
  Notifications* (Percolator). OSDI 2010. https://research.google/pubs/pub36726/
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm.* USENIX ATC 2014.
  https://raft.github.io/
