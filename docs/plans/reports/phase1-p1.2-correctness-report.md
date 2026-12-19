# ReduntDB — P1.2 Correctness & Recovery Report

> Status: **implemented** (Phase 1, milestone P1.2 — `PLAN.md` §20.6). This is the written
> correctness report the milestone requires: the fault matrix, the invariants verified
> against each fault, the evidence, and the residual gaps.
>
> Companion: [`phase1-p1.2-fault-matrix.md`](./phase1-p1.2-fault-matrix.md) (the matrix itself).

---

## 1. Objective and scope

Validate correctness under failures across the **integrated single-node system**, not only
at the transaction layer. The M3 harness already proved the transaction layer recovers;
P1.2 extends the same *real child-process* fault harness across the integrated path — the
commit path with a live secondary index, the write path's projection maintenance, and the
operational backup path — and states the matrix, the invariants, and the limits of the
evidence.

Faults are induced by **real process termination** (`abort()` / SIGABRT), never simulated
by a panic. See the [fault matrix](./phase1-p1.2-fault-matrix.md) §1 for the mechanism.

---

## 2. Invariants verified

Each invariant is asserted by the automated tests named in the matrix
([`phase1-p1.2-fault-matrix.md`](./phase1-p1.2-fault-matrix.md) §2).

| Invariant | Meaning | Verified by |
|-----------|---------|-------------|
| **Committed durability** | After recovery from any fault, every transaction whose `Commit` marker reached stable storage is present and visible. | Fault #3 (M3 + integrated), #4, #6; `all_committed_transactions_survive_a_crash`. |
| **No uncommitted visibility** | No transaction that had not reached its commit marker is visible to any reader after recovery. | Fault #1, #2. |
| **Atomic record + index** | A record version and its secondary-index entries are persisted together; a crash between their assembly and persistence leaves **neither**. | Fault #7. |
| **Index–source consistency** | After recovery, a query served by an index returns exactly the rows the source holds, proven by a scan-count assertion (`scanned == 1`). | Fault #3, #7 (definition intact), `recovery_is_idempotent_across_repeated_reopens`. |
| **Projection staleness bound** | A crash during maintenance leaves the projection *stale* (a bounded, reported lag), never corrupt; it converges once maintenance resumes. | Fault #8. |
| **Backup integrity** | A crash mid-backup yields a truncated archive that restore **rejects**; the source directory is untouched. | Fault #9. |
| **Replay idempotence** | Recovery never double-applies a transaction; repeated crash/recover cycles observe the same committed state. | `recovery_is_idempotent_across_repeated_reopens`, `recovery_is_repeatable_and_never_double_applies`. |
| **No panic on recovery** | Recovery from any injected fault completes without panicking, and a corrupt mid-log / torn tail is reported or truncated rather than silently accepted. | `mid_log_corruption_is_reported_not_silently_truncated`, `torn_tail_is_discarded_and_the_log_stays_usable`. |

### 2.1 Why record + index are atomic

The commit path assembles the record versions **and** the secondary-index entries into a
single `WriteBatch` applied by one `StorageEngine::commit` (ADR-004 IDX-4), and both are
recorded in the same WAL transaction. `DuringIndexUpdate` fires *after* assembly but
*before* any persistence, so the atomic test (`crash_during_index_update_...`) proves the
all-or-nothing property directly: neither the record nor its index entry is present.

### 2.2 Why the projection is stale, never corrupt

Projection maintenance runs on the write path *after* the source commit is durable
(`redunt-server/src/shard.rs`). `DuringProjectionMaintenance` fires in that window, so the
source is durable while the projection lags. The test observes the projection in `READY`
state with a positive `pending_changes` count and fewer materialized rows than the source,
then drives a further write that drains the backlog — demonstrating convergence rather
than corruption.

---

## 3. Evidence

All evidence is automated and runs under `make check` (`--all-features` enables
`fault-inject`), so it is reproducible from a clean checkout:

| Suite | File | Tests |
|-------|------|-------|
| Integrated fault harness (P1.2) | [`crates/redunt-server/tests/faults.rs`](../../../crates/redunt-server/tests/faults.rs) | 5 |
| Transaction-layer fault harness (M3) | [`crates/redunt-tx/tests/recovery.rs`](../../../crates/redunt-tx/tests/recovery.rs) | 12 |

The integrated suite uses the child binary
[`crates/redunt-server/src/bin/integrated_fault_driver.rs`](../../../crates/redunt-server/src/bin/integrated_fault_driver.rs),
which drives the real `Shard` (records + indexes + projections) and the real `redunt-ops`
backup. It is a test-only artifact (`doc = false`, never part of the library API).

`make check` is green: determinism, `cargo fmt --check`, clippy `-D warnings`, rustdoc
`-D warnings`, build, full test suite, and the duplicate-code gate.

---

## 4. Completion gates (`PLAN.md` §20.6)

1. **Every fault point has an automated test.** Met — see the matrix (§2); the point set is
   `FaultPoint::ALL` (9 points).
2. **After recovery: committed transactions survive, uncommitted are invisible.** Met —
   invariants *Committed durability* and *No uncommitted visibility*.
3. **Indexes and projections are consistent with source after recovery.** Met — invariants
   *Atomic record + index*, *Index–source consistency*, and *Projection staleness bound*.
4. **Recovery is idempotent under repeated crash/recover cycles.** Met — invariant *Replay
   idempotence*.
5. **A written correctness report records the matrix, the invariants, and residual gaps.**
   Met — this document plus the [fault matrix](./phase1-p1.2-fault-matrix.md).

---

## 5. Residual gaps (honest limits of the evidence)

The invariants above hold **for the modelled faults on a single node**. This report does
**not** claim the following:

- **Power-loss durability.** Faults are induced by process termination (`abort()`), which
  models a crash, not a power cut. Whether bytes handed to the OS but not yet on the
  platter survive is a storage-device property; `commit` returns success only after an
  explicit `fsync` of the WAL (the durability barrier), so a crash between `fsync` and
  return is covered, but media-level reordering/flush lies are not modelled here.
- **Distributed faults.** Node crash, network partition / split-brain, replica loss,
  rolling restart, and rebalance-under-load are **out of scope** for P1.2 and are covered
  by P1.6 (`PLAN.md` §20.10).
- **Checkpoint policy and tuning.** The checkpoint fault point proves a committed record
  survives rotation; it does **not** validate a checkpoint *policy*, recovery-time SLO, or
  tombstone-GC interaction (see [`recovery.md`](../architecture/recovery.md) §13).
- **Index replay-vs-rebuild.** P1.2 proves the record+index write is atomic and consistent
  after recovery for the implemented path; it does not exercise a rebuild-on-mismatch
  policy, which is not implemented.
- **Coverage beyond the named points.** Only the enumerated boundaries inject failures;
  faults at other code locations (e.g. inside the substrate) are not modelled.
- **Fault-injection is feature-gated.** The aborting behaviour is compiled only under
  `fault-inject`; production builds contain an inlined no-op, so a production binary cannot
  be made to abort through `REDUNT_FAULT_POINT`.
