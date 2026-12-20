# Phase 2 — Durability contract (P2.1.6)

**Deliverable of P2.1.6** (`PLAN.md` §21.5). This document states, **per acknowledgement
mode**, exactly what ReduntDB persists before it acknowledges, what quorum and replica
state are required, which failure classes each guarantee covers, what recovery must
reconstruct, and where the data-loss boundary sits — always distinguishing a **process
crash** from a **machine crash / power loss**.

The rule this document obeys (ADR-006, `PLAN.md` §21): **never claim durability that is not
implemented and tested.** Every guarantee below names the code that implements it and the
test that exercises it. Anything untested is listed in [§7](#7-what-is-not-claimed).

Cross-references: `phase-2-raft-persistence.md` (§3 crash safety, §4 ordering, §6 carried-forward
limitations) · `replication.md` (§4 read modes, §11 contract) · `redunt-tx/src/wal.rs`
(single-node WAL durability) · `redunt-replica/src/contract.rs` (encoded consistency contract).

---

## 1. Failure classes (the vocabulary)

| Class | What it models | Detected by |
|-------|----------------|-------------|
| **Process crash** | The database process dies (panic, `abort`, `SIGKILL`) while the OS and its page cache survive. | Reopen and recover from the files. |
| **Machine crash / power loss** | The host loses power or resets; the OS page cache may be lost; the storage device may receive a torn write. | Only survives if the write was `fsync`ed *and* the device honours `fsync`. |
| **Minority replica failure** | Some replicas (fewer than a quorum) are down or restarted. | Raft quorum; the group stays available. |
| **Majority replica failure** | A quorum of replicas is down. | The group loses availability (writes stay `Pending`); no conflicting history is produced. |
| **Media corruption** | A disk returns bit-rot beyond what CRC32 catches. | **Not covered.** |
| **Byzantine fault** | A replica behaves arbitrarily/maliciously. | **Not covered** (Raft's threat model). |

The whole design targets the first four classes. The last two are explicitly out of scope.

---

## 2. Acknowledgement modes

A write is *acknowledged* only when the caller receives `Commit::Committed`. `Commit::Pending`
is **not** an acknowledgement — it is an explicit "not durable" answer. Reads are not
acknowledgements; their modes are summarised in [§5](#5-read-modes-not-acknowledgements).

### 2.1 Mode A — Raft quorum commit (the durable consensus path)

The default for the replicated path. `RaftGroup::propose` / `propose_on` return
`Commit::Committed` only after the entry is durable on a quorum.

| Requirement | Value |
|-------------|-------|
| **Required persistence, in order** | (1) leader appends the entry to its log and `fsync`s **before** any follower is asked to persist it; (2) each follower appends and `fsync`s before it acks; (3) the leader advances the commit index once a majority has the entry durable. |
| **Required quorum** | `quorum(rf) = rf/2 + 1` (`contract.rs::quorum`). RF=3 ⇒ 2; RF=5 ⇒ 3. |
| **Required replica state at ack** | A majority has the entry in its **durable** log. The state-machine application may lag the commit index at ack time (it is caught up before the call returns on the current synchronous path, but the guarantee is on the durable-log quorum, not on every state machine). |
| **Implements** | `redunt-replica/src/consensus.rs` (`process_ready`, `propose_on`), `redunt-replica/src/raft_store.rs` (`append_entries`, `save_hard_state`, `save_commit`). |
| **Tests** | `consensus::tests::a_leader_based_quorum_write_commits_and_replicates`, `a_durable_group_commits_and_persists_to_disk`, `a_write_below_quorum_is_pending_not_durable`, `a_failed_persistence_is_never_acknowledged`. |

### 2.2 Mode B — Pending (explicitly not durable)

When no quorum has durably acknowledged the entry (replicas down, partitioned, or a
persistence error), the proposal is **not** acknowledged.

| Requirement | Value |
|-------------|-------|
| **Required persistence** | None — this is the honest "not durable" answer. |
| **Required quorum** | Not reached. |
| **Replica state** | The entry may exist on some replicas' durable logs (uncommitted). It must **never** be reported as committed, and it may be truncated by a later leader. |
| **Implements** | `consensus.rs::propose_on` (returns `Commit::Pending` when `commit_index < index`); the persistence-error path returns `Err` rather than `Pending`. |
| **Tests** | `a_write_below_quorum_is_pending_not_durable`, `a_failed_persistence_is_never_acknowledged`, `a_restart_never_exposes_an_uncommitted_proposal_as_committed`. |

### 2.3 Mode C — Single-node local commit (the Phase 1 colocated path)

The colocated single-partition write path (`redunt-server` `Shards::execute`) acknowledges
after the owning node's local WAL `fsync`. It is **not** replicated.

| Requirement | Value |
|-------------|-------|
| **Required persistence** | The database WAL record is written and `fsync`ed (`redunt-tx/src/wal.rs`: `sync`/`sync_all`). |
| **Required quorum** | None — one node's local disk. |
| **Required replica state** | The owning replica's WAL and storage engine. |
| **Covers** | Process crash of that node (recovery replays the fsync'd WAL). |
| **Does not cover** | Loss of that node's disk/host. There is no replica to fail over to on this path. |
| **Tests** | The Phase 1 WAL + recovery suites (`redunt-tx`, `redunt-server`); this milestone does not change this path. |

---

## 3. The persistence boundary per operation (what makes Mode A true)

The durable Raft store (`raft_store.rs`) is **fsync-on-every-mutation**: there is no
group-commit or batched-`fsync` mode yet (a P2.4 performance question, not a correctness
one). Every mutation returns a `Result` and is `?`-propagated by the driver, so a failed
persistence aborts the `Ready` instead of advancing past it.

| Mutation | Durability operation | Interrupted-write outcome |
|----------|----------------------|---------------------------|
| append entries | write framed entries, `sync_all` | torn tail truncated on recovery; never acknowledged |
| conflict truncation | `set_len` at a frame boundary, then append | boundary preserved; torn tail discarded |
| hard state (`term`/`vote`/`commit`) | atomic rewrite of `raft.state` (`write .tmp` → `fsync` → `rename` → `fsync(dir)`) | previous state intact |
| commit / applied watermark | same atomic `raft.state` rewrite | previous state intact |
| conf state | same atomic `raft.state` rewrite | previous state intact |
| snapshot install | atomic `raft.snapshot` rewrite → log reset → state rewrite (§3.6 of the persistence doc) | old-or-new, never mixed |
| compaction | atomic `raft.log` rewrite (temp + `rename`), plus the snapshot write | old-or-new, never mixed |

**"Never acknowledge before durability"** is therefore structural: `Commit::Committed` is
returned only when `commit_index >= index`, and the commit index can only advance after the
durable-log quorum exists.

---

## 4. Recovery expectations

On restart, `RaftStore::open` → `RawNode::new` recovers:

1. **Log** — a torn tail is truncated and reported (`RecoveryReport::torn_tail_bytes`); a
   **mid-log hole** (a corrupt frame with a valid frame after it) is a **hard error**, never a
   silent truncation of committed data.
2. **Hard state** — `term`, `vote`, `commit`, `applied`, `ConfState` from `raft.state`; a
   present-but-corrupt state file is a hard error.
3. **Snapshot** — `raft.snapshot` (CRC32-guarded); a corrupt snapshot is a hard error.
4. **Clamping** — `commit = min(commit, durable_last_index)`; `applied = min(applied, commit)`;
   a snapshot's index dominates the state file's `applied`/`commit`. Clamping is never silent
   (`RecoveryReport::was_clamped`).
5. **State machine** — reconstructed from the snapshot payload plus the committed log suffix
   (`consensus.rs::recover_applied`), the same `(snapshot.index, commit]` window the library
   replays on startup.
6. **Membership** — a durable, committed `ConfState` wins over a stale configuration file.

A restarted node returns as a **follower** carrying its recovered term; it must win a fresh
election before it can authorize a write, and it reports its lag rather than serving stale
data as current.

**Tests** — `raft_store::tests::{a_torn_tail_is_truncated_on_reopen, a_mid_log_hole_is_a_hard_error,
a_corrupt_state_file_is_a_hard_error, recovery_clamps_commit_and_applied_to_the_durable_log,
compaction_persists_a_snapshot_and_drops_the_prefix, installing_a_snapshot_resets_the_log_and_dominates_state}`;
`consensus::tests::{a_restarted_follower_reconstructs_the_state_machine,
a_restarted_leader_does_not_authorize_writes_until_a_new_election,
a_restart_recovers_the_persisted_term_and_vote, multiple_follower_restarts_converge,
a_restart_recovers_a_committed_membership_change,
a_restart_after_compaction_recovers_from_the_snapshot_plus_log,
a_restart_never_exposes_an_uncommitted_proposal_as_committed,
a_restarted_node_reports_its_lag_rather_than_stale_data_as_current}`.

---

## 5. Read modes (not acknowledgements)

Reads never change durability, but they must not *overstate* it (`read.rs`).

| Mode | Consistency | Guards against |
|------|-------------|----------------|
| `LinearizableLeader` | observes every prior commit | stale leader (read-index/lease) |
| `LeaderLease` | linearizable within a time-bounded lease | stale leader (lease expiry) |
| `FollowerRead` | bounded-stale; **reports** `lag` | silently presenting stale data as fresh |

A follower read returns the replica's applied index and its lag; a caller cannot mistake stale
data for current. Tests: `read::tests::leader_modes_are_strong_but_followers_report_staleness`,
`redunt-replica/tests/read_consistency.rs`.

---

## 6. Data-loss boundary (stated as an inequality)

For **Mode A**, an acknowledged (committed) write is **not lost as long as a majority of the
replica set's disks survive** — because the ack required a majority to have the entry durable.
If a majority fails, availability is lost (writes stay `Pending`), but **no two leaders commit
conflicting histories** (Raft election safety, guaranteed by the persisted `term`/`vote`).

For **Mode C**, an acknowledged write is **not lost as long as that single node's disk
survives**. There is no other copy: losing the node loses the data.

The boundary is therefore:

* **Covered:** process crashes at any point (before/during/after append, replication, commit,
  application, snapshot, compaction), minority replica restarts, and message loss/partition.
* **Covered on a device that honours `fsync`:** machine crash / power loss of data that was
  `fsync`ed before the crash — because the code `fsync`s (log, state, snapshot, directory
  entries) before anything depends on it.
* **Not covered:** loss of a quorum of disks (Mode A) or the single node's disk (Mode C);
  media corruption that CRC32 cannot detect; Byzantine behaviour; and hardware that lies about
  `fsync` (e.g. a volatile write cache that discards `fsync`ed data).

---

## 7. What is *not* claimed

Stated so it cannot be mistaken for delivered work:

* **No hardware fault-injection.** The fault-injection harness models **process** failure
  (including `SIGKILL`/`abort`) with real child processes and real persistent storage
  (P2.1.7), not hardware/power failure. The power-loss column in [§6](#6-data-loss-boundary-stated-as-an-inequality)
  is a property of `fsync`, not a tested behaviour.
* **No `fsync`-honesty verification.** We assume the OS/device honour `fsync`. We do not (and
  cannot, from user space) test a device that lies.
* **The durable Raft path is not on the server request path.** It is validated in
  `redunt-replica` and its multi-process harness; `redunt-server` still serves locally-owned
  partitions via Mode C. Integration of the consensus path into the request path follows this
  milestone.
* **No cross-log ordering.** The consensus log and the engine WAL are separate; no ordering
  between them is asserted (`phase-2-raft-persistence.md` §3.1, §6).
* **No performance guarantee.** `fsync`-per-mutation is the current cost; batching is deferred.
* **The applied state machine is the feasibility command map**, not `RedbStore`/the
  `RecordStore` (snapshot payloads carry the map). The persistence rules apply to the real
  engine unchanged once substituted, but that substitution is not yet done.

**This milestone does not make ReduntDB production-ready.**
