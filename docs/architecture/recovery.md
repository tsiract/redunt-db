# ReduntDB — Crash Recovery

> **Status: Phase 0 — provisional.** This document must remain consistent with the
> canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008). Where it disagrees,
> the overview wins and the disagreement must be raised as a change request.
>
> Recovery implements **ADR-005** (MVCC + WAL + OCC) locally and connects to **ADR-001**
> (storage substrate) and **ADR-006** (projection engine). It is a *design target*; only
> the parts exercised by Experiment 3 (transactions/WAL) and Experiment 4 (projections)
> are validated by code so far. No timing/throughput numbers are claimed until §12
> measures them.

---

## 1. Scope

Recovery covers **how a single node returns to a correct, committed state after an
unclean shutdown** (crash, kill -9, power loss), covering:

- the **storage** layer (records + their MVCC versions),
- the **WAL** and its torn tail,
- **in-flight** transactions at crash time,
- **indexes**,
- **projections** (derived data),
- and the **replication** interaction (a crashed replica catching up — see
  [`replication.md`](./replication.md) §8).

It does **not** define distributed recovery protocols (those are deferred with
distributed transactions, ADR-005).

---

## 2. Recovery model — layers

Recovery proceeds **bottom-up**, each layer built on the one below:

```
                 ┌──────────────────────────────────────────────┐
   projections   │ re-derive from source change log / resume lag │   ← derived, rebuildable
                 ├──────────────────────────────────────────────┤
   indexes       │ replay index deltas OR rebuild from records   │   ← derived, rebuildable
                 ├──────────────────────────────────────────────┤
   MVCC store    │ version chains rebuilt via WAL replay         │   ← authoritative
                 ├──────────────────────────────────────────────┤
   WAL           │ replay from last checkpoint; truncate torn tail│  ← durability source
                 ├──────────────────────────────────────────────┤
   storage engine│ redb: own WAL + committed root (ADR-001)      │   ← substrate durability
                 └──────────────────────────────────────────────┘
```

**Principle:** authoritative data (records + their versions) is recovered from the
**WAL**; derived data (indexes, projections) may be **replayed** if its log is
available, or **rebuilt** from authoritative data if not. Recovery must never make
derived data authoritative.

---

## 3. WAL replay

**Facts (ADR-005):** the WAL is a sequence of **length-prefixed, CRC-protected frames**.
Each frame describes a committed (or prepared) mutation.

- On startup the engine replays WAL frames **in order** from the last durable checkpoint
  (or the log start) to the log tail.
- Replay **re-applies committed frames** to the MVCC store, reconstructing version
  chains (see §10). Non-committed frames are handled per §6.
- Because the substrate (redb) has its own durability/WAL, the layering must be
  explicit: the **ReduntDB WAL** provides the logical transaction/version semantics the
  substrate cannot infer; the substrate provides page-level durability. **Open question:**
  how much of the logical WAL can be delegated to the substrate's transaction log versus
  maintained above it (**verify** with redb's transaction API).

**Guarantee-documentation rule (ADR-005 / `PLAN.md` §11 Exp. 3):** replay proving a
record *is present* is not a claim of ACID. State exactly which guarantees replay
restores (durability, atomicity, version ordering) and which it does not.

---

## 4. Torn-tail handling

**Fact:** a crash can leave a **partially written** final WAL frame (torn tail) — a
length prefix without its payload, or a payload with a mismatched CRC.

- **Detection:** read the frame; if the length is impossible (exceeds remaining bytes),
  or the **CRC32 does not match**, the frame is **torn/invalid**.
- **Handling:** a torn frame at the **tail** is **truncated** (discarded); it was never
  acknowledged as committed, so discarding it is correct. Any frame **before** a torn
  frame must have validated — a mid-log corruption is a **hard error**, not a tail to
  drop (fail loudly; do not silently skip).
- **After truncation:** the log is repositioned at the last valid frame boundary and
  writes resume.

```
... [valid frame n-2][valid frame n-1][torn frame n]        <- crash
                                        ^ truncate here
   replay n-2, n-1; discard n; resume appending at n's offset
```

- **Idempotency link:** because a frame is either fully valid or fully discarded, replay
  is safe to repeat (see §7).

---

## 5. Checkpointing

**Fact:** replaying an unbounded WAL is not viable; the WAL must be periodically
**checkpointed**.

- A **checkpoint** records the durable state of the MVCC store (and index state) at a
  known logical position (a WAL LSN), such that replay can start **after** that LSN.
- **Trigger policy:** by WAL size, elapsed time, or transaction count. Too frequent →
  wasted IO; too rare → long recovery. This is a tunable with an explicit trade-off
  (measure: recovery time vs steady-state overhead, §8).
- **Checkpoint consistency:** the checkpoint must capture a **consistent** point (no
  in-flight transaction partially included). redb's snapshot/transaction boundary is a
  natural fit (**verify** its snapshot guarantees).
- After checkpoint, WAL segments before the checkpoint LSN may be **reclaimed**, but
  the retention must respect replication (a lagging replica may still need older
  entries — see [`replication.md`](./replication.md) §5).

---

## 6. Redo/undo of in-flight transactions

At crash time some transactions are **not committed**. Recovery must produce the effect
of "uncommitted transactions never happened."

- **Redo (committed):** committed mutations in the WAL are **re-applied** (idempotent).
  This is the primary job — make committed data durable and visible.
- **Undo (uncommitted):** mutations belonging to transactions that had **not** reached
  commit are **not** re-applied as committed; their provisional effects are discarded
  (in a single-node, single-writer or OCC model, an uncommitted transaction often left no
  durable committed state at all, so "undo" is frequently a no-op — but the design must
  not assume that).
- **Commit record as the decision point:** the presence of a **commit record** for a
  transaction is the authority. Two cases:
  - commit record present → redo all its mutations atomically;
  - commit record absent → discard its mutations (or resolve per §7).
- **Atomicity scope (ADR-005):** single-node first. Crash recovery guarantees atomic
  multi-record batches on **one node**; cross-partition atomicity is deferred.

```
WAL tail at crash:
  TxA: begin, put(r1,v2), put(i1..), COMMIT      -> redo (durable)
  TxB: begin, put(r2,v9)                          -> no commit -> discard
```

---

## 7. Idempotent replay

**Requirement:** replaying the WAL (fully, or a suffix after a checkpoint) must be
**idempotent** — applying it twice yields the same state as applying it once.

- Achieved by making each redo **keyed by its log position/version**: a mutation that is
  already present (same `CommitTs` / same log LSN) is **skipped**, not re-applied.
- **Why it matters:** (a) a crash *during* recovery must be safe to retry; (b) a
  checkpoint boundary is defined by an LSN, so replay-from-checkpoint may legitimately
  re-touch records the checkpoint already includes.
- **Projection side (§9) is the hard part:** applying a change event twice must not
  double-count an aggregate. This needs per-projection **applied-LSN/version** tracking
  so a duplicate event is a no-op (a projection analogue of the WAL LSN).

---

## 8. Recovery-time metrics

Recoverability must be **observable**, not asserted (`PLAN.md` §12 measures recovery
time):

| Metric | Meaning |
|--------|---------|
| `recovery.wal_bytes_replayed` | Bytes replayed from the last checkpoint |
| `recovery.frames_replayed` | Number of redo frames applied |
| `recovery.frames_truncated` | Torn/invalid frames dropped at the tail |
| `recovery.duration_ms` | Wall-clock time from start to "ready to serve" |
| `recovery.checkpoint_lsn` | LSN replay started from |
| `recovery.tx.redone` / `recovery.tx.discarded` | Committed vs aborted-in-flight transactions |
| `projection.recovery.rebuilt` / `.resumed` | Projections fully rebuilt vs resumed from lag |
| `index.recovery.replayed` / `.rebuilt` | Indexes replayed vs rebuilt |

**Recommendation:** expose these as structured events (`tracing`) and as counters
(`metrics`), and report recovery time **as a function of WAL size** in §12 rather than a
single anecdote.

---

## 9. Projection recovery after crash (ADR-006)

Projections are **derived** and crash recovery for them has **two valid strategies**:

```
        projection state after crash
                  │
        ┌─────────┴──────────┐
        v                    v
   RESUME from lag      REBUILD from source
 (replay change log      (re-scan authoritative
  after last applied      source records and
  projection LSN)         recompute the projection)
        │                    │
   fast if log intact;    always correct;
   needs idempotency      expensive (full scan)
   + applied-LSN tracking
```

- **Resume from lag (preferred when the change log is durable).** Each projection
  tracks its **applied-LSN / applied `CommitTs`** and **pending changes**. After a crash
  the projection worker resumes replaying change events from that position forward.
  This mirrors Materialize's "recovery by reconstitution, not recomputation."
- **Rebuild (fallback / explicit).** If the change log was truncated past the
  projection's applied position, or if state is suspect, the projection is **rebuilt**
  by scanning authoritative source records and recomputing. Always correct, always
  expensive.
- **Idempotent change application.** A change event carries the source `CommitTs` and an
  identity; applying an already-applied event is a **no-op** (guarded by the applied-LSN).
  This is what makes resume-after-crash safe and what makes "recover after process
  interruption" (Exp. 4, step 11–12) correct.
- **ATOMIC vs ASYNC/DEFERRED.** An ATOMIC projection shares the source transaction, so
  it is recovered **with the source** (replay re-applies both). ASYNC/DEFERRED
  projections recover via the worker path above and may be **temporarily stale** after
  recovery — which **must be reported** (lag metadata), never hidden.
- **Never report stale as fresh.** After recovery, lag metadata (last applied source
  commit, projection version, pending changes, failed updates) must reflect the true
  post-crash position.

---

## 10. Relationship to MVCC version chains

**Facts (ADR-005):** versions are tagged by `CommitTs`; deletes are tombstones.

- Recovery **reconstructs version chains**: for a record, replay produces the ordered set
  of `(CommitTs, value|tombstone)` versions. A read at snapshot `T` selects the newest
  version with `CommitTs <= T`.
- **Ordering is what matters:** replay must preserve `CommitTs` ordering. If the WAL is
  the source of `CommitTs`, replay is naturally ordered; if timestamps come from a clock
  (HLC), recovery must reconstruct a **monotonic** order (**verify** the timestamp source,
  see [`replication.md`](./replication.md) §14 open question 10).
- **Tombstones are durable.** A delete that is committed must produce a durable tombstone
  version; recovery must restore it, or a deleted record could "resurrect" after crash.
- **Reclamation is not recovery's job.** Old versions are reclaimed by the substrate /
  GC (compaction or checkpoint) once no snapshot needs them; recovery must not drop
  versions that a live snapshot could still read (**verify** interaction with redb's
  snapshot semantics).

---

## 11. Index recovery / rebuild

Indexes are **independent, derived structures** (ADR-004, canonical principle #11).

- **Replay path (preferred):** if index deltas are logged (in the same transaction/WAL
  as the record change, or in a derived index log), recovery replays them, restoring the
  index **without a scan**. Index maintenance is a transaction-time activity, so the
  index delta should be part of the same atomic unit as the record write.
- **Rebuild path (fallback):** if the index log is missing/truncated, rebuild the index
  by scanning authoritative record versions and re-inserting index entries. Correct but
  O(records).
- **Consistency rule:** an index must never claim an entry for an uncommitted/undone
  record, nor miss one for a committed record. Both replay and rebuild must reconstruct
  the index from **committed** state.
- **Open question:** whether index deltas live in the primary WAL (simple, one log) or a
  separate index log (independent rebuild); **recommend** primary-WAL deltas for Phase 1
  with a documented rebuild fallback.

---

## 12. What is validated vs unimplemented

**Validated by Phase 0 experiments (design targets; results pending — no numbers yet):**

| Area | Experiment | What it exercises |
|------|------------|-------------------|
| WAL replay + commit/abort | **Exp. 3** (transactions) | Simulated-crash recovery; record versions; basic OCC; which guarantees hold |
| Torn-tail handling | **Exp. 3** | Truncating an invalid tail; redo idempotency |
| Projection resume/rebuild + idempotent change application | **Exp. 4** (projections) | "Simulate process interruption → recover → verify synchronization correctness" (steps 11–12) |

**Unimplemented / unvalidated in Phase 0 (roadmap items):**

- **Checkpointing policy + tuning** (§5) — not exercised; needs measurement.
- **Index recovery replay vs rebuild** (§11) — designed, not built.
- **Replica catch-up recovery** — see [`replication.md`](./replication.md); Exp. 8 is a
  feasibility prototype, not a recovery implementation.
- **Cross-partition / distributed recovery** — **deferred** with distributed
  transactions (ADR-005).
- **Recovery-time metrics** (§8) — defined; not yet emitted or measured.
- **Interaction with a swappable substrate** (redb vs RocksDB) — only redb is in scope.

---

## 13. Provisional status and open questions

**Provisional.** Recovery is validated only to the extent Experiment 3 and 4 exercise it.
**Open questions:**

1. **WAL ownership** — how much logical WAL sits above vs inside the substrate (§3).
2. **Checkpoint mechanism** — reuse redb snapshots vs a ReduntDB-level checkpoint (§5).
3. **Undo necessity** — whether an uncommitted transaction can ever leave durable
   partial state (determines if undo is more than a no-op) (§6).
4. **Commit-record semantics** — single-node commit record format and its atomic write.
5. **Index delta logging** — primary WAL vs separate index log (§11).
6. **Projection change-log durability** — where the change log lives and its retention vs
   rebuild cost (§9).
7. **Tombstone GC interaction** — when tombstones/old versions are safe to reclaim.
8. **Recovery SLO** — a target recovery-time bound to drive the checkpoint policy.

---

## References

- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Mohan, C. et al. *ARIES: A Transaction Recovery Method Supporting Fine-Granularity
  Locking and Partial Rollbacks Using Write-Ahead Logging.* ACM TODS 1992.
  https://dl.acm.org/doi/10.1145/128765.128770
- Garcia-Molina, H., Salem, K. *Main Memory Database Systems: An Overview* (recovery
  trade-offs). IEEE TKDE 1992.
- redb (ACID, commit protocol, WAL, crash recovery). https://github.com/cberner/redb
- McSherry, F. et al. *Differential Dataflow.* CIDR 2013 (incremental re-derivation).
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Materialize documentation (recovery by reconstitution, not recomputation).
  https://materialize.com/docs/
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm* (Raft
  log replay / snapshots). USENIX ATC 2014. https://raft.github.io/
- Internal: [`reduntdb-overview.md`](./reduntdb-overview.md),
  [`replication.md`](./replication.md),
  [`../research/storage-engine-comparison.md`](../research/storage-engine-comparison.md),
  [`../research/materialize.md`](../research/materialize.md).
