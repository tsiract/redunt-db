# ADR-005: Transaction Model

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).
**Partially implemented by M3** — single-node local scopes (1–2) now have a working
implementation in `crates/redunt-tx`; see "Implementation status (M3)" below. The decision
itself is unchanged.

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-005 |
| Title | Transaction model — MVCC snapshot version chains + WAL + OCC → snapshot isolation |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-001 (storage engine), ADR-006 (projection engine), ADR-007 (partitioning), ADR-008 (concurrency) |
| Supersedes | — |

## Implementation status (M3)

M3 built the first single-node transaction engine in the new `redunt-tx` crate (WAL + MVCC
record versions + OCC), realizing the decision above for **local scopes 1–2** without changing
it. What is implemented and measured:

| Decision point | M3 implementation | Evidence |
|----------------|-------------------|----------|
| MVCC snapshot version chains, deletes as tombstones | `record_version_key` = `record_prefix` + inverted big-endian `commit_ts` (ADR-009); `FLAG_TOMBSTONE`; read at a snapshot `ts` returns the newest version `<= ts` | `crates/redunt-tx/tests/mvcc.rs` |
| Length-prefixed, CRC-protected WAL frames with torn-tail recovery | `crates/redunt-tx/src/wal.rs`; `WAL_FORMAT_VERSION = 1`; torn tail discarded/truncated, mid-log corruption is a hard error | `wal.rs` unit tests; `tests/recovery.rs` |
| OCC: write-write conflicts abort and retry (first-committer-wins) | validate-on-commit; `TxError::Conflict`; per-record conflict, deterministic rejection | `crates/redunt-tx/tests/occ.rs` |
| Durability ordering: WAL `fsync` **before** the commit becomes visible/acknowledged | append `Begin`/`Put`/`Delete` → `Commit` marker → `fsync` WAL → apply → publish `visible_ts` → ack | `manager.rs`; `tests/recovery.rs` (child-process `SIGABRT`) |
| Snapshot isolation (not serializability) | honored — SI only; serializable + distributed commit remain deferred | `tests/occ.rs`, `tests/mvcc.rs` |

Documented M3 limitations (see `results.md` §6 and `.checkpoint.md`): no garbage collection
(snapshot safety must be demonstrated first); commit serializes on one manager-level commit
critical section; **process-crash** recovery is demonstrated, **power-loss** durability is not
claimed; no distributed commit.

## Context / Problem

ReduntDB must provide **transactional, durable, atomic** operations on authoritative source
records **without** forcing relational modeling, foreign keys, or normalization
(`PLAN.md` §6). Derived projections (ADR-006) may be updated asynchronously under an explicit
consistency contract, but source writes must be correct. The subsystem must therefore deliver:

1. A **consistent snapshot** view for readers, with no reader/writer blocking.
2. **Atomic** commit of a set of record and index mutations.
3. **Durability** and crash recovery that never silently loses an acknowledged commit.
4. An honest **conflict** story: conflicts abort and retry — the system must say so.
5. **No global coordination** on the ordinary write path (ADR-007).

Phase 0 scope is deliberately narrow: **snapshot isolation on one node first**; serializable
isolation and distributed transactions are explicitly **deferred** (ADR-005, `PLAN.md` §14).

```
Record R (UUIDv7)  R.chain: [v1 ts=100] -> [v2 ts=140] -> [v3 ts=190:tombstone]
  read@ts=170 -> newest version <= 170  => v2
  read@ts=200 -> newest version <= 200  => tombstone => R absent
```

## Decision

1. **MVCC snapshot version chains** tagged by a monotonic `CommitTs`; a read at `CommitTs = T`
   returns the newest version with `CommitTs <= T`; deletes are **tombstones** (versioned, not
   physical removal). MVCC is applied at the **logical record layer** so the substrate
   (ADR-001) need not know the model.
2. **Write-ahead log** of **length-prefixed, CRC-protected frames** with **torn-tail
   recovery**: a frame is valid only if its declared length is fully present *and* its CRC
   matches; anything else at the tail is discarded, so recovery never half-applies a commit.
3. **Optimistic concurrency control (OCC):** reads validate at commit against the snapshot;
   write conflicts **abort and retry**. Default is abort-and-retry, not blocking.
4. Target isolation: **snapshot isolation**, single node first; serializable isolation and
   distributed commit are **deferred**.
5. A tiered **transaction scope** model in which only local scopes (1–3) are in Phase 0.
6. An explicit **projection-consistency interaction** (ATOMIC / ASYNC / DEFERRED) and a
   standing **guarantee-ledger rule** (never claim ACID from a simple successful write test).

### Guarantee-ledger rule (never claim ACID from a simple write test)

`PLAN.md` §11 Exp.3 and the canonical overview forbid claiming ACID from a simple successful
write test. Every prototype and release must publish an itemized ledger:

| Guarantee | Source records (scopes 1–3) | ATOMIC projection | ASYNC/DEFERRED projection |
|-----------|-----------------------------|-------------------|---------------------------|
| Atomicity | Provided | Provided (shared txn) | Not provided |
| Durability | Provided (WAL + fsync) | Provided | Eventually, with lag |
| Isolation | Snapshot isolation | SI | Explicit modes only |
| **Serializability** | **NOT provided (deferred)** | NOT provided | NOT provided |
| Distributed atomic commit | **NOT provided (deferred)** | N/A | N/A |
| Projection freshness | Real-time | Atomic | **Lag by design; must be inspected** |

## Candidate Approaches Considered

| Dimension | Candidates | Chosen |
|-----------|-----------|--------|
| Visibility | (a) 2PL with reader shared locks; (b) PostgreSQL in-heap `xmin`/`xmax` + vacuum; (c) MVCC snapshot version chains + tombstones layered above the substrate | **(c)** |
| Conflict handling | (a) Pessimistic locking; (b) Optimistic (validate read-set/write-set at commit); (c) Hybrid | **(b)** |
| Durability | (a) Rely solely on the substrate's WAL (redb); (b) ReduntDB-managed length-prefixed CRC frames; (c) Unframed append-only log | **(b)** |
| Scope | five scopes from single-record to cross-shard distributed | **Scopes 1–3 only (Phase 0)** |

### Transaction scopes (`PLAN.md` §6.1)

| # | Scope | Phase | Cost | Guarantees |
|---|-------|-------|------|------------|
| 1 | Single-record | **Phase 0** | Lowest | Atomicity + durability for one record |
| 2 | Multi-record, one partition | **Phase 0** | Low | Full local SI, atomic, durable (the fast path) |
| 3 | Multi-partition, same node | **Phase 0** | Low–Medium | Local SI across partitions; atomic on one node |
| 4 | Multi-node | Deferred | High | Requires a distributed commit protocol |
| 5 | Cross-shard distributed | Deferred | Highest | 2PC/consensus; extra latency, locks, coordinator |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **MVCC (c)** | Readers never block writers and vice versa; a snapshot pins one `CommitTs`; substrate-independent (ADR-001); avoids PostgreSQL-style in-heap bloat + vacuum | Old versions accumulate until reclaimable (needs a GC horizon); per-read chain traversal for hot keys; long-lived snapshots pin old versions (cf. ScyllaDB tombstones) |
| **WAL frames (b)** | One recovery mechanism covers records **and** indexes; the length prefix + CRC detects/truncates a partial tail deterministically | Redundant with redb's internal WAL (double logging) unless carefully layered; more code to get right; per-frame CRC CPU cost |
| **OCC (b)** | No blocking in the common path; reads free and concurrent; matches canonical ADR-005 and the FoundationDB model | Hostile to hot keys — write-write conflicts cause abort/retry storms |
| **Pessimistic (a)** | Predictable under contention; no retry storms | Blocks the common path; lock-manager cost; deadlock handling — not Phase 0 |

## Performance Implications

- Reads are O(chain length) but typically O(1) because the newest visible version is first;
  writes append rather than overwrite, suiting an append-friendly substrate.
- WAL `fsync` policy (per-commit vs batched/group commit) is the dominant latency lever;
  framing/CRC overhead is small relative to the disk write.
- OCC throughput is excellent at low conflict; under high conflict, useful throughput
  collapses into wasted retries. Conflict rate is the key metric (Exp.3 / Exp.6).
- Local scopes (1–3) avoid network round trips entirely — the single largest win.
- No throughput numbers are claimed; they are a Phase 0 §12 benchmark deliverable.

## Operational Implications

- Must expose the oldest pinned `CommitTs` (GC horizon) and run a bounded reclamation process;
  a stuck long-lived snapshot delays reclamation and grows version storage.
- Applications must implement retry loops; the system must expose conflict/abort rates;
  hot-key workloads need partitioning/bucketing (ADR-007), not a global lock.
- Recovery must be deterministic and must never interpret a torn tail as a valid commit; the
  on-disk frame format is a compatibility contract.
- The ReduntDB log vs redb WAL split must be documented so durability claims stay honest
  (guarantee-ledger rule).

## Recommendation and Rationale

Adopt **MVCC snapshot chains (c) + framed WAL (b) + OCC (b) → snapshot isolation**, applied at
the logical record layer. Keep scopes 1–3 local; defer distributed commit (scopes 4–5).
Rationale: it satisfies the canonical ADR-005, whose approach is validated at scale by
FoundationDB and TiKV, and it keeps the ordinary write path local and fast (ADR-007, ADR-008).
Accepted trade-offs: a GC/reclamation subsystem and an abort-and-retry burden on applications.
Why not 2PL: blocking on the common path contradicts ADR-008. Why not in-heap PostgreSQL MVCC:
it drags in vacuum and bloat that a version-chain layer avoids.

### Projection consistency interaction (ATOMIC / ASYNC / DEFERRED)

| Mode | Source ↔ projection boundary | Guarantee |
|------|------------------------------|-----------|
| `SYNC ATOMIC` | share one transaction boundary | updated iff source commits; no pending window |
| `SYNC ASYNC` | durable worker off the commit log | every committed source change eventually applied; lag allowed and exposed |
| `SYNC DEFERRED` | batch / schedule / explicit maintenance | applied as a defined batch; freshness only after the batch |

ATOMIC projections are updated iff the source commits; ASYNC/DEFERRED run **off** the commit log and
never block the write path; a failed projection update is retried idempotently and never corrupts
projection state (`PLAN.md` §6.2). The database must never report a projection as current when
it is stale.

## Confidence Level

**High** for the model and scopes 1–3: MVCC snapshot chains + WAL + OCC are the canonical choice
(ADR-005) and are validated in production by FoundationDB and TiKV; torn-tail framing is
standard (PostgreSQL WAL, redb committed-root). **Medium-High** for the exact split between the
ReduntDB commit log and redb's internal WAL, and for GC-horizon policy. Adequacy under high
contention is **unmeasured** (a Phase 0 target).

## Evidence and References

- `docs/plans/architecture/transaction-model.md` — the decision-support doc for this ADR.
- `docs/plans/architecture/reduntdb-overview.md` §3.2 (ADR-005) — canonical decision.
- `docs/inspirations/foundationdb.md` §5–§6 (OCC, concurrency) and `docs/inspirations/tikv.md` §5/§9
  (Percolator 2PC/MVCC, cross-Region cost).
- `docs/inspirations/postgresql.md` §3 (WAL), §5 (MVCC/SSI), §11 (bloat/vacuum).
- All performance statements here are **structural expectations, not measurements**.

## Finality and Revisit Triggers

**Provisional (Phase 0).** Revisit when any of:

- Exp.3 shows the GC horizon/reclamation cadence is unworkable for a target workload.
- OCC abort rates are unacceptable for a target workload, prompting a measured pessimistic path
  for known-hot keys.
- The ReduntDB-log vs redb-WAL layering is resolved differently.
- A decision to add serializable isolation or distributed commit is proposed.
- No benchmark may be quoted as fact until reproduced per `docs/plans/benchmarks/*`.

## Consequences

**Positive:** non-blocking reads, stable snapshots, honest conflict semantics, local fast
writes, a substrate-independent durability story, and a documented guarantee boundary.

**Negative:** version/tombstone accumulation and a GC subsystem; abort-and-retry burden on
applications under contention; the deferred distributed path leaves some future workloads
without cross-node atomicity.

## References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` §3.2 (ADR-005, canonical).
- ReduntDB `docs/plans/architecture/transaction-model.md`; `docs/inspirations/foundationdb.md`; `docs/inspirations/tikv.md`; `docs/inspirations/postgresql.md`.
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Kung, H. T., Robinson, J. T. *On Optimistic Methods for Concurrency Control.* ACM TODS 1981.
  https://dl.acm.org/doi/10.1145/319566.319567
- Mohan, C. et al. *ARIES: A Transaction Recovery Method … Write-Ahead Logging.* ACM TODS 1992.
  https://dl.acm.org/doi/10.1145/128765.128770
- Ports, D. R. K., Grittner, K. *Serializable Snapshot Isolation in PostgreSQL.* VLDB 2012.
  https://www.vldb.org/pvldb/vol5/p1850_danrkports_vldb2012.pdf
- Peng, D., Dabek, F. *Large-scale Incremental Processing Using Distributed Transactions and
  Notifications* (Percolator). OSDI 2010. https://research.google/pubs/pub36726/
