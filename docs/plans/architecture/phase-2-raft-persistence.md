# Phase 2 — Raft persistence architecture (P2.1.1 audit)

**Deliverable of P2.1.1** (`PLAN.md` §21.5). This document is the *concrete persistence
architecture* the durable-consensus milestone is built from. It is written against the code as
it exists at the start of Phase 2 (`main` @ `1b3e677`), and every claim below names the file and
line it was read from. Nothing here is aspirational: where the current implementation differs
from the target, the gap is stated explicitly.

---

## 1. What exists today (the audited surface)

| Concern | Where it lives today | State |
|---------|---------------------|-------|
| Raft state machine driver | `crates/redunt-replica/src/consensus.rs` | Real, drives `etcd-io/raft` |
| Raft log + hard state | `raft::storage::MemStorage` | **In-memory only** |
| Applied state machine | `RaftGroup.applied: BTreeMap<u64, Vec<u8>>` | **In-memory only** |
| Database durability (single node) | `crates/redunt-tx/src/wal.rs` | Real, fsync + CRC frames |
| Substrate | `crates/redunt-storage/src/engine.rs` (`StorageEngine`) | Real (`MemoryStore`, `RedbStore`) |
| Snapshot payloads | `raft::Snapshot` (data always empty) | **Not implemented** |
| Node transport | `crates/redunt-server/src/node.rs` | Real, synchronous, framed |
| VP ownership | `crates/redunt-server/src/cluster.rs`, `redunt-partition` | Real, epoch-fenced |
| Consistency contract (encoded) | `crates/redunt-replica/src/contract.rs` | Real, tested |

### 1.1 The one line that defines P2.1

`crates/redunt-replica/src/consensus.rs`:

```rust
struct Replica {
    raw: RawNode<MemStorage>,
    domain: FailureDomain,
}
```

and its own module documentation states the boundary outright:

> `MemStorage` is an in-memory `Storage`: it holds the Raft *log* and hard state, not the
> replicated state machine's data. This module keeps the applied commands in memory too. Wiring
> the log to the durable WAL and snapshotting the real engine is the cluster/server integration,
> not this feasibility module.

That is the limitation P2.1 removes.

### 1.2 Exactly what is lost on a crash today

Because `MemStorage` is the only store, a process restart loses, for every partition:

1. **The log** — all entries (no `append` reaches a disk).
2. **Hard state** — `term`, `vote`, and `commit`. A restarted node therefore has no memory of the
   term it voted in, which is a *safety* problem in Raft, not merely a redundancy loss: a node that
   forgets its vote may vote twice in one term.
3. **The commit index / applied index** — nothing to recover from.
4. **Snapshot metadata** — none is ever written (`ready.snapshot()` is only ever *installed*, and
   the payload is empty in every Phase 1 test).

Note what is *not* lost today only because the process has not restarted: nothing. There is no
partial durability to reason about — the whole consensus state is volatile.

### 1.3 The Phase 1 write path, in order

`RaftGroup::propose_on` → `RawNode::propose` → `pump()` → `drain()` → `process_ready`, whose own
doc comment already states the intended order:

```rust
self.drain();
if let Some(leader) = self.leader() { replica.raw.ping(); self.drain(); }
```

```rust
let mut ready = replica.raw.ready();
outbox.extend(ready.take_messages());
if !ready.snapshot().is_empty() { let _ = store.wl().apply_snapshot(ready.snapshot().clone()); }
let committed = ready.take_committed_entries();
Self::apply_committed(&mut replica.raw, &store, committed, &mut applied);
if !ready.entries().is_empty() { let _ = store.wl().append(ready.entries()); }
if let Some(hs) = ready.hs() { store.wl().set_hardstate(hs.clone()); }
outbox.extend(ready.take_persisted_messages());
let mut light = replica.raw.advance(ready);
if let Some(commit) = light.commit_index() { store.wl().mut_hard_state().set_commit(commit); }
```

The *structure* is already the correct `Ready` discipline (the library's split between
`take_messages` — safe to send before persisting — and `take_persisted_messages` — only safe after
persisting — is respected, and `advance` follows). Three things make it non-durable:

1. **`store.wl().append(...)` and `set_hardstate(...)` ignore their `Result`.** `let _ = …`. Even
   with a durable store, a failed append would be silently swallowed and `advance` would run
   anyway, acknowledging durability that did not happen.
2. **`mut_hard_state().set_commit(...)` mutates in place** — a `&mut` escape hatch that by
   construction cannot persist anything.
3. **Timing of acknowledgement.** `propose_on` returns `Commit::Committed` when
   `commit_index() >= index` (in-memory). With no persistence, "committed" means "a quorum's
   *memory* holds it".

## 2. Requirement: which state must be durable, and why

Raft's own correctness rules (Raft paper §5.4.2 / Figure 2) require only two things to be
**stable storage** before a message that depends on them is sent: the **log entries** and
`currentTerm`/`votedFor`. Everything else is derivable. ReduntDB persists more than the minimum,
deliberately, and each addition is justified below.

| State | Raft requires? | ReduntDB persists it? | Why |
|-------|---------------|----------------------|-----|
| Log entries `(index, term, type, data, context)` | **Yes** — before acking an `AppendEntries` | Yes | The log *is* the replicated data. |
| `currentTerm` | **Yes** | Yes | Prevents a node from regressing its term and double-voting. |
| `votedFor` | **Yes** | Yes | Election safety: one vote per term. |
| `commit` | No (derivable) | Yes | Makes recovery deterministic and lets a restarted follower report an honest lag immediately; never *trusted* over a value re-derived from a quorum (§3.4). |
| `applied` | No | Yes | Recovery must know how far the state machine was advanced; a value ahead of the durable state machine would lose data (§3.3). |
| Snapshot metadata + payload | No | Yes | Required for a restarted node to recover without the full log, and to serve a lagging replica whose prefix was compacted (P2.1.4). |
| Membership (`ConfState`) | No | Yes | Preserves group membership across restart. |
| Applied state machine | No | **Derived**, not stored separately | It is a pure function of (snapshot, log prefix). Storing it twice would create a second source of truth that can disagree with the first. |

The last row is the central architectural decision of P2.1 and is expanded in §3.

## 3. The persistence architecture

### 3.1 Decision: a dedicated durable Raft store, not the database WAL

The database WAL (`redunt-tx/src/wal.rs`) is a **record log of logical transactions**
(`Begin`/`Put`/`Delete`/`Commit`/`Abort`/`Checkpoint`) for the single-node storage engine. The
Raft log is a **replicated log of opaque consensus entries** with different requirements:

* different *ordering* semantics — a Raft entry becomes durable *before* the message that
  acknowledges it is sent, and before `advance`; a WAL frame becomes durable before the commit
  returns to the client;
* **truncation** — the Raft log is truncated and overwritten on conflict resolution (`append`
  with a lower first index truncates the suffix), which the WAL never does;
* **compaction with a snapshot watermark** — the Raft log is compacted against a snapshot index,
  and the invariant "the log never loses an entry still needed for recovery" must hold;
* **hard state** — term/vote/commit are not WAL records at all;
* two different file *lifetimes*: the Raft log for a partition is independent of the engine's WAL.

Forcing the Raft log through the WAL's record model would conflate a consensus log with a
recovery log and make the "never discard an entry still needed" invariant impossible to state.
**Decision: `redunt-replica` gains its own durable store**, sharing the *established* primitives —
the LEB128 codec (`redunt_core::codec`) and the CRC32 implementation (`crc32fast`, already a
workspace dependency) — while defining its own framing and its own durability contract. The
framing is deliberately *not* copy-pasted from the WAL; see §5.

**Mismatch identified (as P2.1.1 requires).** There is currently **no** coordination at all
between the Raft log and the engine WAL: the Raft path is not on the server request path, and the
engine's own durability is managed per-shard by `redunt-tx`. P2.1 does **not** merge them (that is
the cluster/server integration after this milestone); it makes the *consensus* side durable and
defines the ordering contract that a later integration must obey (§4). This mismatch is recorded
as an explicit, carried-forward limitation.

### 3.2 Where each piece lives

One directory per replica, so a partition's group is a set of independent durable stores:

```
<root>/<vp>/node-<id>/
    raft.log        append-only framed entries          (the replicated log)
    raft.state      atomically-rewritten hard state     (term, vote, commit, applied, conf state)
    raft.snapshot   atomically-rewritten snapshot       (metadata + state-machine payload)
```

* **`raft.log`** — `magic(8) || version(u32 le) || reserved(4) || frame*`; every frame is
  `payload_len(u32 le) || crc32(payload)(u32 le) || payload`, and the payload is
  `index(uvarint) || term(uvarint) || entry_type(u8) || data_len(uvarint) || data || ctx_len(uvarint) || ctx`.
  Entries are append-only **except** on conflict truncation and compaction, which rewrite the file
  atomically (§3.5).
* **`raft.state`** — fixed-size little-endian fields plus the protobuf-encoded `ConfState`, guarded
  by a CRC32 over the body. **Rewritten in full, atomically** (write `…tmp` → `fsync` → `rename` →
  `fsync(dir)`), so an interrupted write can only ever leave the previous state intact — never a
  half-state. This is why a missing/corrupt state file is a *hard error*, not a "torn tail".
* **`raft.snapshot`** — `crc32(u32 le) || meta_len(u32 le) || meta || data_len(u64 le) || data`,
  rewritten atomically by the same protocol as `raft.state`.
* Only the **entry index** is held in memory (`index → (term, type, file offset, length)`); entry
  payloads and snapshot data are read from the file on demand, so memory does not scale with the
  log or the snapshot size.

### 3.3 The applied state machine is *derived*, never independently persisted

The replicated state machine is not written as its own file. It is reconstructed:

```
state_machine = apply(snapshot.payload @ snapshot.index) then replay(entries (snapshot.index, commit])
```

Persisting it a second time would create two sources of truth that can disagree after a crash —
the exact class of bug the "no false durability" rule forbids. Consequences that the
implementation must honour:

* **`applied` must never exceed what is durably reconstructible.** On recovery,
  `applied = min(applied, commit)` and `commit = min(commit, durable_last_log_index)`. A recovered
  `applied` that pointed beyond the durable log would mean the state machine had advanced past
  data that could not be re-read — a silent data loss. It is clamped, and clamping is *not*
  silent: the store exposes what it clamped (`RecoveryReport`).
* **Application must be idempotent.** Replaying `(applied, commit]` after a crash that happened
  *after* the state machine advanced but *before* `applied` was persisted re-applies entries.
  Idempotence is therefore not a nicety; it is what makes the design correct (P2.1.3).

### 3.4 The persisted commit index is an optimization, never an authority

A restarted node must not claim a commit index it cannot justify. Two rules:

1. `commit` is clamped to the durable last log index on recovery (§3.3).
2. The commit index that a follower *serves reads at* remains the library's own value, derived
   from the leader's `AppendEntries`/heartbeat — the recovered value is only a starting point.

### 3.5 Crash safety of each mutation

| Mutation | Protocol | Interrupted-write outcome |
|----------|----------|---------------------------|
| `append(entries)` (pure append) | write frames, then `fsync` if policy is `Always` | a partial final frame → **torn tail**, truncated away on recovery; it was never acknowledged |
| `append(entries)` (conflict truncation) | truncate the file at the first overwritten index, then append | the truncation point is a frame boundary; a torn tail is discarded |
| `compact(upto)` | rewrite `raft.log` to `raft.log.tmp` with the retained frames → `fsync` → `rename` → `fsync(dir)` | either the old or the new log, never a mixture |
| `set_hard_state` / `set_commit` / `set_applied` / `set_conf_state` | full atomic rewrite of `raft.state` | previous state intact |
| `apply_snapshot` | atomic rewrite of `raft.snapshot`, then reset the log, then rewrite `raft.state` | see §3.6 |
| recovery of `raft.log` | scan frames, verify CRC | **torn tail** ⇒ truncate to the last intact boundary and report it; **mid-log hole** (a corrupt frame with valid frames after it) ⇒ hard error, never silently truncated |

The torn-tail/mid-log distinction is the same rule the database WAL already applies
(`wal.rs` §"Torn tail vs. mid-log corruption"), reached independently here because it is the
correct rule for any CRC-framed append-only file — not because it was copied.

### 3.6 Installing a snapshot: the ordering that must not be reordered

`apply_snapshot` is the riskiest mutation, because it moves three durable facts at once. The
order is fixed and must be preserved:

1. Persist the **new snapshot** (metadata + payload) atomically.
2. Reset the log (its prefix is now inside the snapshot).
3. Persist **state**: `commit = snapshot.index`, `applied = snapshot.index`,
   `hard_state.term = max(term, snapshot.term)`, `conf_state = snapshot.conf_state`.

If a crash happens between (1) and (3), recovery sees a snapshot file *newer* than the state file.
The recovery rule is: **the snapshot's index is authoritative over the state file's
`applied`/`commit`** — recovery takes `commit = applied = snapshot.index` when
`snapshot.index > state.applied`, because the snapshot was durably written before the state was,
and Raft guarantees a replica must never apply below a snapshot it has accepted. If a crash happens
before (1) completes, the atomic rename means the *old* snapshot is still in place and the old
state still matches it. Both orderings are recoverable; the reverse ordering (state before
snapshot) would allow "applied = N with no snapshot N and no log N", which is unrecoverable.

### 3.7 How a restarted node rejoins its partition group

1. `RaftStore::open(dir)` reads `raft.log` (recovering a torn tail), `raft.state`, and
   `raft.snapshot`, and applies the clamping rules of §3.3/§3.6.
2. `RawNode::new(config, store, logger)` is constructed **from the recovered store**, so the
   library sees the recovered `term`, `vote`, `commit`, and the recovered log — it does not start
   from an empty state.
3. If the recovered store is uninitialized (no log, no snapshot) the node is a **new** member: its
   `ConfState` is set from the configured membership, exactly as `MemStorage::new_with_conf_state`
   did.
4. If the recovered store **is** initialized, membership is *not* overwritten from configuration —
   the durable `ConfState` wins, because a membership change committed before the restart must not
   be rolled back by a stale config file.
5. The node then acts as an ordinary Raft peer: it campaigns only if it is the configured
   campaigner and the election timer expires, and it accepts `AppendEntries` from the current
   leader. A restarted follower is caught up incrementally, or by snapshot if the leader has
   compacted past its index (P2.1.4).
6. A restarted node **never serves a stale read as current**: reads continue to be guarded by the
   library's applied/commit indices (`follower_read` reports its own lag), and VP ownership
   fencing (`redunt-server/src/cluster.rs`) still gates writes by ownership epoch. A restarted
   leader must win a fresh election before it can authorize a write.

## 4. The consensus ↔ application-state ordering contract (P2.1.3)

The single ordering the system must preserve, end to end:

```
propose
  → entry appended to the leader's durable log        (fsync before anything depends on it)
  → entry replicated; a quorum has it durable         (each follower fsyncs before its ack)
  → commit index advances                             (only then is the entry committed)
  → state machine applies the entry                   (idempotent)
  → database transaction applies                      (later integration; same rule)
  → client acknowledgement                            (only after a durable quorum)
```

Enforcement points in the implementation:

* `append` and every state mutation **return a `Result`** and are `?`-propagated — the Phase 1
  `let _ = …` swallows are removed. A failed persistence must abort the `Ready` rather than
  `advance` past it.
* `mut_hard_state()` (an unpersistable `&mut` escape hatch) is **deleted**; commit advancement
  goes through a persisting `set_commit`.
* `Commit::Committed` is returned only when the commit index implies a **durable** quorum.

Failure handling required by the milestone, and where each is decided:

| Failure | Required behaviour |
|---------|--------------------|
| persistence fails during `append` | do not `advance`; the proposal must not be reported committed; surface a typed error |
| replication never reaches a quorum | `Commit::Pending`, and it stays `Pending` (already correct in Phase 1, kept) |
| leader change mid-proposal | the entry may be lost (it was never committed) or must be re-proposed; it must never be reported committed |
| repeated proposal of the same command | application must be idempotent |
| interrupted application | recovery re-applies `(applied, commit]` |
| recovery after commit-before-application | the same replay path covers it; `applied` is the durable watermark |

## 5. Duplicate-code and reuse posture

The framing constants and the frame layout are **structurally similar** to the database WAL's,
because both are CRC-framed append-only logs — that shape is the correct shape, and there are only
so many ways to write it. The implementation reuses the *actual* shared code rather than copying
it:

* `redunt_core::codec::{write_uvarint, read_uvarint, read_bytes}` — the LEB128 codec;
* `crc32fast::hash` — the checksum primitive;
* `raft::util::limit_size` — the library's own `max_size` entry-batching rule, so `entries()`
  batches exactly as `MemStorage` does.

Everything else (the frame header fields, the state file, the snapshot file, the recovery rules)
is new code with a different shape from the WAL's record model. The quality gate's
duplicate detector (`make check` stage 7, `minTokens: 50`, `threshold: 3`) is the objective check
on this claim, and it must stay green.

## 6. What P2.1 does *not* do (carried-forward limitations)

Stated here so they cannot be mistaken for delivered work:

* **The Raft path is still not on the server request path.** `redunt-server` continues to serve
  locally-owned partitions from `Shards::execute`; the durable consensus path is validated in
  `redunt-replica` and its own multi-process harness. Wiring it into the request path is the
  integration that follows this milestone.
* **The consensus log and the engine WAL are not unified**, and no cross-log ordering is asserted
  (§3.1).
* **The applied state machine is the feasibility module's command map**, not `RedbStore`/the
  `RecordStore`. Snapshot payloads carry that map, not an engine snapshot. The persistence
  architecture and the ordering contract are the deliverables here; substituting the real engine is
  a later, mechanical change *provided* the ordering contract in §4 is respected.
* **No power-loss (machine-crash) claim beyond the device's own fsync guarantee**, and the fault
  injection harness models *process* failure (including `SIGKILL`), not hardware failure. The
  durability contract (`docs/plans/architecture/phase-2-durability-contract.md`) states exactly
  which failure classes are covered.
* **No performance claim.** The fsync-per-append cost is real and is a P2.4 question.
