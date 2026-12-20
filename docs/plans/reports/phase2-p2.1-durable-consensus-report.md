# ReduntDB — P2.1 Durable Consensus and Distributed Recovery — Milestone Report

> Status: **implemented, tested and gate-green — awaiting explicit acceptance** (Phase 2,
> milestone P2.1 — `PLAN.md` §21.5). Passing `make check` is **not** acceptance (`PLAN.md`
> §21.2/§21.6).
>
> Companion deliverables:
> [`phase-2-raft-persistence.md`](../architecture/phase-2-raft-persistence.md) (P2.1.1 audit),
> [`phase-2-durability-contract.md`](../architecture/phase-2-durability-contract.md) (P2.1.6
> contract).

---

## 1. Objective and scope

Eliminate the in-memory Raft persistence limitation and establish a **durable** consensus
implementation integrated with ReduntDB's storage and transaction lifecycle. The consensus
protocol is **not** written here — it is the established `etcd-io/raft` state machine (ADR-007);
this milestone makes its state **durable** and **recoverable**, and proves the guarantees with
**real child processes** over **real persistent storage**.

Scope delivered (P2.1.1–P2.1.7):

| Sub-item | Deliverable | Where |
|----------|-------------|-------|
| P2.1.1 | Persistence-architecture audit | [`docs/plans/architecture/phase-2-raft-persistence.md`](../architecture/phase-2-raft-persistence.md) |
| P2.1.2 | Durable `raft::storage::Storage` backend | [`crates/redunt-replica/src/raft_store.rs`](../../../crates/redunt-replica/src/raft_store.rs) |
| P2.1.3 | Enforced consensus ↔ application-state ordering | [`crates/redunt-replica/src/consensus.rs`](../../../crates/redunt-replica/src/consensus.rs) |
| P2.1.4 | Snapshot + compaction integration | same two modules |
| P2.1.5 | Real restart and rejoin recovery | `consensus.rs` (`restart`, `recover_applied`) |
| P2.1.6 | Written durability contract per acknowledgement mode | [`docs/plans/architecture/phase-2-durability-contract.md`](../architecture/phase-2-durability-contract.md) |
| P2.1.7 | Multi-process fault-injection validation | [`crates/redunt-replica/tests/raft_faults.rs`](../../../crates/redunt-replica/tests/raft_faults.rs) + [`src/bin/raft_fault_driver.rs`](../../../crates/redunt-replica/src/bin/raft_fault_driver.rs) |

---

## 2. What is durable (P2.1.2 / P2.1.4)

`RaftStore` is one replica's `Storage` on disk, laid out under `<root>/<vp>/node-<id>/`:

```text
raft.log       append-only CRC-framed entries (the replicated log)
raft.state     atomically-rewritten hard state (term, vote, commit, applied, ConfState), CRC32-guarded
raft.snapshot  atomically-rewritten snapshot (metadata + payload), CRC32-guarded
```

* **Every mutation is synchronous and returns a `Result`**, and the driver `?`-propagates it — a
  failed append/state write **aborts the `Ready`** instead of advancing past it, so the driver can
  never acknowledge a write it did not durably record.
* **Torn tail vs mid-log hole.** A torn trailing frame is truncated and reported; a corrupt frame
  *followed by a valid one* is a **hard error** — committed data is never silently discarded.
* **Atomic rewrites** (`write .tmp` → `fsync` → `rename` → `fsync(dir)`) leave the previous
  `raft.state` / `raft.snapshot` intact on an interrupted write.
* **Fixed ordering** for snapshot install and compaction: **snapshot → log reset/rewrite →
  state**, so recovery never trusts a half-written snapshot.
* **Clamping is reported**, never silent (`RecoveryReport`): `commit ≤ durable last index`,
  `applied ≤ commit`, a snapshot index dominates the state file.

## 3. The ordering contract (P2.1.3)

```text
propose
  → entry appended to the leader's durable log   (fsync before anything depends on it)
  → replicated; a quorum has it durable           (followers fsync before acking)
  → commit index advances                         (only then is the entry committed)
  → state machine applies the entry              (idempotent — keyed by log index)
  → client acknowledgement                        (only after a durable quorum)
```

`Commit::Committed` is returned only when `commit_index >= index`. `Commit::Pending` is an
explicit "not durable" answer, never an acknowledgement. Application is idempotent because the
applied state machine is keyed by log index and Raft's Log-Matching property fixes the bytes at a
given index — replaying `(applied, commit]` after a crash is therefore safe.

## 4. Restart and rejoin (P2.1.5)

`RaftGroup::restart` drops and re-creates a replica's `RawNode` over the re-opened `RaftStore`,
recovering the persisted term, vote, log, commit, applied watermark, membership, and snapshot. A
restarted node returns as a **follower** with its recovered term, so it can neither resume stale
leadership nor re-use a vote. Its state machine is reconstructed by `recover_applied` — the
snapshot payload plus the committed log suffix, the same `(snapshot.index, commit]` window the
library replays on startup.

---

## 5. Fault-injection validation (P2.1.7)

### 5.1 Mechanism

Ten Raft-boundary [`FaultPoint`](../../../crates/redunt-core/src/fault.rs) variants were added and
wired into the persistence and application paths:

| Boundary | Point | Fired in |
|----------|-------|----------|
| before an append is written | `BeforeLogAppend` | `raft_store::append_locked` |
| after the bytes reach the file, before `fsync` | `DuringLogAppend` | `raft_store::append_locked` |
| after the append is `fsync`ed, before the hard state | `AfterLogAppend` | `raft_store::append_locked` |
| after the local append + hard state, before shipping | `BeforeReplicate` | `consensus::process_ready` |
| after the hard state is flushed | `AfterHardStatePersist` | `raft_store::save_hard_state` |
| before a committed entry is applied | `BeforeApplyEntry` | `consensus::apply_committed` |
| after a batch is applied + watermark persisted | `AfterApplyEntry` | `consensus::process_ready` |
| after quorum ack, before the client is told | `BeforeClientAck` | `consensus::propose_on` |
| before a snapshot is written | `BeforeSnapshotPersist` | `raft_store::{compact,apply_snapshot}_locked` |
| after a compaction snapshot, before the log rewrite | `AfterSnapshotPersist` | `raft_store::compact_locked` |

A test can **arm** a point programmatically (`fault::arm`/`disarm`, an atomic override of the
`REDUNT_FAULT_POINT` env var) so a child process runs its setup normally and then aborts on the
operation under test. The abort is a real `std::process::abort()` (SIGABRT), compiled only under
the `fault-inject` feature (enabled by `--all-features` in `make check`, **off** in production).

The child binary `raft_fault_driver` drives a real `RaftGroup<RaftStore>` over a real directory and
aborts at the named boundary in one of three scenarios (`quorum`, `isolated`, `compacted`). The
parent — a fresh process — reopens the same directory and asserts the invariants.

### 5.2 Injected matrix and what each boundary proves

| Scenario | Boundary | Durable state after the crash | Invariant proven |
|----------|----------|-------------------------------|------------------|
| quorum | `BeforeLogAppend` | append absent everywhere; commit at the pre-existing prefix | uncommitted never durably committed |
| quorum | `DuringLogAppend` | frame present on the leader (page cache survives), **uncommitted** | an entry on disk ≠ an acknowledged write |
| quorum | `AfterLogAppend` | leader log has the entry, **uncommitted** | fsync ≠ commit |
| quorum | `BeforeReplicate` | leader has it, followers do not, **uncommitted** | no quorum ⇒ no commit |
| quorum | `AfterHardStatePersist` | leader commit index covers the entry | committed write survives |
| quorum | `AfterApplyEntry` | leader commit index covers the entry | committed write survives |
| quorum | `BeforeClientAck` | all replicas hold the entry | committed write survives; ack follows durability |
| quorum | `BeforeApplyEntry` | entry durable on the leader, commit index **not yet** persisted | commit index is derivable — the reopened group re-derives it |
| isolated | all four pre-commit points | commit index never advances below quorum | below-quorum writes are never committed |
| compacted | `BeforeSnapshotPersist` | snapshot absent, log intact; prefix recoverable | compaction ordering is crash-safe |
| compacted | `AfterSnapshotPersist` | snapshot present, log rewrite not yet done; prefix recoverable | old-or-new, never mixed |

### 5.3 Invariants verified (the milestone's list)

| Invariant | Asserted by |
|-----------|-------------|
| **Committed writes survive** supported failures | `durably_committed_write_survives_the_crash`, `committed_entry_survives_before_the_commit_index_is_persisted`, `snapshot_compaction_crash_recovers_the_committed_prefix` |
| **Uncommitted writes are never exposed as committed** | `uncommitted_entry_is_never_durably_committed`, `isolated_proposal_never_advances_the_durable_commit_index` |
| **Recovered nodes converge** | `recovered_nodes_converge_on_one_history`, `assert_no_conflicting_committed_entries` (used by every scenario) |
| **No two leaders commit conflicting histories** | `assert_no_conflicting_committed_entries` (Log-Matching on the committed prefix) |
| **Applied state matches committed state** | `open_replica` asserts every recovered committed index `≤` the durable commit index; `recover_applied` derives applied from the committed window |
| **Recovery is repeatable** | `recovery_is_repeatable` (three successive reopens identical) |

---

## 6. Completion gates (`PLAN.md` §21.5)

| Gate | Status |
|------|--------|
| Production Raft storage durable | **Met** — `RaftStore` (P2.1.2) |
| Hard state and log entries persist correctly | **Met** — `raft.state`/`raft.log` + recovery tests |
| Persistence ordering documented and enforced | **Met** — `phase-2-raft-persistence.md` §4; `?`-propagated driver |
| Client acknowledgement follows the durability contract | **Met** — `phase-2-durability-contract.md` §2.1; `BeforeClientAck` |
| Snapshot creation and installation durable | **Met** — atomic snapshot writes; `snapshot_compaction_crash_recovers_the_committed_prefix` |
| Log compaction safe | **Met** — never discards unapplied entries; compaction crash test |
| Restart recovers consensus and application state | **Met** — `restart`/`recover_applied` (P2.1.5) |
| Fault injection covers the persistence/application boundaries | **Met** — the ten-boundary matrix (§5) |
| No committed-data loss within the supported failure model | **Met** — committed-prefix tests |
| No split-brain writes within the tested model | **Met** — persisted `term`/`vote`; single-leader convergence test |
| Existing distributed tests remain green | **Met** — `quorum.rs`, `contract.rs`, `read_consistency.rs` unchanged and green |
| `make check` passes | **Met** — green (7 stages, including clippy/rustdoc `-D warnings` and jscpd) |
| Durability limitations explicitly documented | **Met** — `phase-2-durability-contract.md` §1, §6, §7 |

### Evidence (commands run)

```text
cargo test -p redunt-replica --all-features --locked --test raft_faults   # 7 passed
make check                                                               # quality gate passed
```

Library coverage: 52 `redunt-replica` lib tests (25 `consensus`, 10 `raft_store`, plus
`group`/`log`/`contract`/`read`) and 7 multi-process integration tests in `raft_faults.rs`.

---

## 7. Honest limitations (what is *not* claimed)

* **Process-crash durability, not power-loss durability.** A crash "during" an append is a
  pre-`fsync` **process** crash; the page cache survives, so the frame is recovered — and the test
  asserts the entry is then **uncommitted**, never an acknowledged write. Machine-crash/power-loss
  durability rests on the code calling `fsync` before anything depends on a write; it is **not**
  hardware-tested, and `fsync`-honesty is assumed, not verified (contract §7).
* **The durable Raft path is not on the server request path.** It is validated in
  `redunt-replica` and its multi-process harness; `redunt-server` still serves locally-owned
  partitions via the single-node WAL path (contract §2.3). Integration follows this milestone.
* **The applied state machine is the feasibility command map**, not `RedbStore`/the `RecordStore`;
  snapshot payloads carry the map. The persistence rules apply unchanged once the real engine is
  substituted, but that substitution is not yet done (contract §7).
* **No cross-log ordering** between the consensus log and the engine WAL is asserted.
* **No performance claim** — `fsync`-per-mutation is the current cost; batching/group commit is a
  P2.4 question.
* **No distributed transactions** (ADR-005); not covered by this milestone.
* **Not production-ready.** This milestone hardens guarantees; it does not make ReduntDB
  production-ready.

---

## 8. Acceptance

P2.1.1–P2.1.7 are implemented against real persistent storage and real child processes, all
injected boundaries fire and are covered by the tests above, and `make check` is green. Per
`PLAN.md` §21.6 the milestone **stops here for explicit acceptance**; P2.2 must not begin until
P2.1 is accepted.
