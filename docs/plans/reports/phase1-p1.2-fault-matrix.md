# ReduntDB — P1.2 Fault Matrix

> Status: **implemented** (Phase 1, milestone P1.2 — `PLAN.md` §20.6). This document is
> the written fault matrix P1.2 requires; the accompanying evidence and residual gaps are
> in [`phase1-p1.2-correctness-report.md`](./phase1-p1.2-correctness-report.md).
>
> Scope: the **integrated single-node system** — the commit path with a live secondary
> index, the write path's projection maintenance, and the operational backup path — not
> only the transaction layer.

---

## 1. Mechanism

Faults are induced with **real process termination**, never simulated by a panic (a
panic would unwind a still-alive process; `PLAN.md` §20.6 requires actual termination):

1. A test spawns a **child process** (a crash driver binary) that drives the real
   components over a data directory.
2. The child is launched with the environment variable `REDUNT_FAULT_POINT=<name>`.
3. [`redunt_core::fault::FaultPoint`](../../../crates/redunt-core/src/fault.rs) is the single
   source of truth for the point set. On each durability- or derivation-relevant boundary
   the code calls `fault::fire(point)`.
4. `fire` aborts the process with [`std::process::abort`](https://doc.rust-lang.org/std/process/fn.abort.html)
   (**SIGABRT**) when the configured point matches — but **only** under the `fault-inject`
   feature (enabled by `--all-features` in `make check`, **off** in every production build).
   Without the feature, `fire` is an inlined no-op.
5. The **parent** reopens the same data directory — a genuine recovery in a fresh process —
   and asserts the invariants.

Because the point set lives in `redunt-core`, the commit path (`redunt-tx`), the
projection-maintenance path (`redunt-server`), and the backup path (`redunt-ops`) all name
the *same* points; the `redunt-tx` re-export keeps the historical
`redunt_tx::fault::fire` / `redunt_tx::FaultPoint` paths valid.

---

## 2. The matrix

`Level` distinguishes the **M3 transaction-layer** harness
([`crates/redunt-tx/tests/recovery.rs`](../../../crates/redunt-tx/tests/recovery.rs), child =
`redunt-tx` `fault_driver`) from the **P1.2 integrated** harness
([`crates/redunt-server/tests/faults.rs`](../../../crates/redunt-server/tests/faults.rs), child =
`integrated_fault_driver`).

| # | Fault point | Fired at | Level | Automated test(s) | Invariant asserted |
|---|-------------|----------|-------|-------------------|--------------------|
| 1 | `BeforeWalWrite` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (before the `Begin`/`Put` frames are written) | M3 | `crash_before_wal_write_leaves_nothing_committed` | No version of the transaction is visible after recovery. |
| 2 | `AfterWalBeginBeforeCommit` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (after the frames, before the `Commit` marker) | M3 | `crash_after_begin_before_commit_discards_the_incomplete_transaction` | An incomplete transaction (no commit marker) is discarded in full. |
| 3 | `AfterWalSyncBeforeApply` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (after the commit marker is `fsync`ed, before the batch is applied) | M3 **and** integrated | `crash_after_wal_sync_before_apply_is_completed_by_recovery`; `crash_after_index_commit_is_durable_leaves_a_consistent_record_and_index`; `recovery_is_idempotent_across_repeated_reopens` | A durable commit marker is replayed: the record **and** its index entry survive; the query is served by the index (`scanned == 1`). |
| 4 | `AfterApply` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (after the batch is applied durably, before publish) | M3 | `crash_after_apply_keeps_the_committed_record` | The applied record is durable and visible after recovery. |
| 5 | `DuringReplay` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (mid-replay at startup) | M3 | `crash_during_replay_leaves_the_log_intact_and_recoverable` | Replay is re-entrant: the log stays intact and a subsequent recovery still succeeds. |
| 6 | `DuringCheckpoint` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (mid checkpoint/rotation) | M3 | `crash_during_checkpoint_preserves_the_committed_record` | Committed records survive a crash during log rotation. |
| 7 | `DuringIndexUpdate` | [`redunt-tx/src/manager.rs`](../../../crates/redunt-tx/src/manager.rs) (after a commit's versions + index entries are assembled, before any is persisted; fired only when the table has indexes) | Integrated | `crash_during_index_update_leaves_neither_record_nor_index_entry` | The record version and its index entries are **atomic**: neither is persisted. The committed index *definition* (catalog) is intact. |
| 8 | `DuringProjectionMaintenance` | [`redunt-server/src/shard.rs`](../../../crates/redunt-server/src/shard.rs) (after the source commit is durable, before the maintenance pass) | Integrated | `crash_during_projection_maintenance_is_stale_but_converges` | The source commit is durable; the projection is **stale, never corrupt** (lag is reported); a later write drains the pending change and the projection converges. |
| 9 | `DuringBackup` | [`redunt-ops/src/backup.rs`](../../../crates/redunt-ops/src/backup.rs) (mid-archive, after an entry length is written) | Integrated | `crash_during_backup_leaves_a_rejected_archive_and_an_intact_source` | The truncated archive is **rejected** by restore (never a silent partial restore); the source directory is untouched. |

Additional M3 recovery properties without a dedicated `fire` point (checked directly):
`all_committed_transactions_survive_a_crash`, `recovery_is_repeatable_and_never_double_applies`,
`memory_engine_recovers_committed_records_from_the_wal_alone`,
`mid_log_corruption_is_reported_not_silently_truncated`,
`torn_tail_is_discarded_and_the_log_stays_usable`.

---

## 3. Coverage

Every point enumerated in `PLAN.md` §20.6 — crash before the WAL write, after begin, after
WAL sync before apply, after apply, during replay, during checkpoint, during an index
update, during projection maintenance, and during backup/restore — has an automated test.
`FaultPoint::ALL` (9 points) is the machine-checked enumeration of that set.

Bounds (what this matrix does **not** claim) are recorded in the residual-gaps section of
[`phase1-p1.2-correctness-report.md`](./phase1-p1.2-correctness-report.md).
