# ReduntDB — Experiment 3: Transactions and WAL

> **Experiment number:** 3 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 3, §12.1; ADR-005;
> `docs/plans/architecture/transaction-model.md`, `docs/plans/architecture/storage-engine.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (PLAN.md §12.3, §14).

## 1. Objective

Build a minimal transactional prototype (WAL, atomic batch writes, commit, abort, crash
recovery, record versions, basic optimistic concurrency control) and determine **whether the
proposed storage substrate can support the intended transaction architecture** (ADR-005:
MVCC snapshot version chains + WAL + OCC → snapshot isolation, single node first).

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** the proposed substrate (redb, ADR-001) plus a ReduntDB-owned
length-prefixed, CRC-protected WAL can implement MVCC snapshot isolation with atomic batches,
deterministic torn-tail recovery, and read-set-validating OCC on a single node.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | Responsibility split between the ReduntDB WAL and the substrate's own durability is unresolved (double logging?) | `storage-engine.md` §7.1, `transaction-model.md` §3 |
| R2 | The substrate's snapshots may not map cleanly onto ReduntDB `CommitTs` snapshot isolation | ADR-005 |
| R3 | MVCC version chains require GC; without it, version storage grows unboundedly | `transaction-model.md` §2 |
| R4 | OCC conflict/abort behaviour under contention is unmeasured | `transaction-model.md` §4 |
| R5 | Recovery may be unable to distinguish a committed batch from a torn tail | `transaction-model.md` §3.1 |

## 3. Features to implement (PLAN.md §11 Exp.3)

| # | Feature | Notes |
|---|---------|-------|
| 1 | WAL | Length-prefixed, CRC-protected frames; single writer |
| 2 | Atomic batch writes | Multi-key mutation applied atomically at commit |
| 3 | Commit | Durable commit boundary + commit marker |
| 4 | Abort | Discard buffered writes; no partial application |
| 5 | Recovery after simulated crash | Torn-tail detection + truncation; replay intact frames |
| 6 | Record versions | MVCC version chains tagged by `CommitTs` (`transaction-model.md` §2.1) |
| 7 | Basic OCC | Read-set/write-set validation at commit; abort-and-retry on conflict |

Snapshot read at a pinned `CommitTs`, tombstones for deletes, and a simplified GC horizon are
included so version behaviour is observable.

## 4. Test / scenario procedure

1. Implement the WAL frame layout (`transaction-model.md` §3.1): `[length][crc32][payload]`
   with a commit marker; implement single-writer append and `fsync` policy.
2. Implement atomic batch commit: buffer record + index deltas, append WAL frame, durable
   commit, then apply.
3. Implement snapshot reads at a pinned `CommitTs` over the version chain (newest version
   `<= CommitTs`; tombstone ⇒ absent).
4. Implement abort: verify no mutation is visible after abort.
5. Implement basic OCC: record read-set/write-set; validate at commit against commits since the
   snapshot; abort conflicting transactions.
6. **Crash simulation:** kill the process at points (mid-frame write, pre-commit marker,
   post-commit-marker pre-apply); restart; verify recovery is deterministic.
7. Run a two-writer conflict scenario; confirm one aborts and a retry succeeds.
8. Exercise delete/tombstone propagation and (simplified) version reclamation.
9. Record raw logs under `docs/plans/benchmarks/`; do not draw ACID conclusions from a single
   successful write.

## 5. What will be measured

- Commit latency (p50/p95/p99) single-record and batched, by `fsync` policy.
- Batch-write throughput vs. batch size; records/transaction.
- WAL append throughput and WAL bytes per commit (write amplification contribution).
- Recovery time vs. WAL size and crash point.
- OCC conflict rate / abort rate under increasing contention; useful (non-aborted) throughput.
- Version-chain read cost vs. chain length; version storage growth and GC effectiveness.
- §12.1 dimensions applicable: records inserted/updated per second, batch write throughput,
  WAL throughput, recovery time, memory consumption, write amplification, CPU utilization.

## 6. Datasets and scale targets

| Dataset | Records | Purpose |
|---------|---------|---------|
| T-S | 10,000 | correctness, crash fuzzing |
| T-M | 100,000 | commit/throughput signal |
| T-L | 1,000,000 | WAL volume / recovery time |
| T-XL | 10,000,000 | where hardware permits |

Workloads: (a) single-record commits; (b) multi-record atomic batches; (c) short transactions
at low contention; (d) a high-contention hot-key variant to exercise OCC aborts (R4);
(e) version-chain stress with a long-running snapshot pinning old versions (R3).

## 7. Comparison baselines

- **WAL layering comparison:** ReduntDB WAL over redb vs. relying solely on redb's own
  durability, to decide the responsibility split (R1). Durability settings must be equivalent.
- **Commit-mode comparison:** per-commit `fsync` vs. grouped/batched commit.
- **Concurrency comparison:** sequential commits vs. concurrent commits (abort/retry included).
- A durable transactional path is never compared against a non-durable write
  (`PLAN.md` §12.3). If a comparison cannot be performed, document why.

## 8. Method and tooling

- **Benchmark harness:** `criterion` for commit/batch/recovery microbenchmarks.
- **Crash testing:** an external harness that kills the process at defined points; `proptest`
  for randomized crash-point and torn-tail generation.
- **Correctness:** `loom` for concurrency-invariant exploration of the OCC/commit logic where
  practical; unit + integration tests per dev standards (`PLAN.md` §16).
- **Instrumentation:** `tracing`/`metrics` for commit latencies, conflict/abort counts, WAL
  bytes; explicit recovery-time timing.
- **Reporting:** p50/p95/p99, throughput, WAL size, crash point, hardware, OS, Rust and
  dependency versions, durability mode. Described, not executed here.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** atomic batches commit durably; recovery deterministically
  discards torn tails and never half-applies a commit; OCC aborts cleanly and retries succeed;
  snapshot reads observe the newest version `<= CommitTs`.
- **What would falsify the hypothesis:**
  - The substrate's snapshots cannot express ReduntDB's `CommitTs` snapshot isolation (R2).
  - Recovery cannot reliably distinguish a committed batch from a torn tail (R5).
  - WAL double-logging (R1) makes the layering pointless or doubles cost unacceptably.
  - OCC abort storms (R4) destroy useful throughput at moderate contention.
  - Version storage grows without a workable GC horizon (R3).

## 10. Risks and limitations of the prototype

- **Guarantee discipline (`PLAN.md` §11 Exp.3, ADR-005 §8):** a successful write is **not**
  proof of ACID. The prototype must enumerate exactly which guarantees are implemented and
  which are missing (see §11 ledger). No blanket "ACID" claim is permitted.
- Scope is **single-node, scopes 1–3 only** (`transaction-model.md` §5); distributed/multi-node
  transactions and serializability are **not** implemented (deferred).
- GC is simplified; long-running snapshots and reclamation cadence are only partially modelled.
- The WAL↔substrate responsibility split is an Exp.3 *output*, not a settled design.
- Crash testing simulates process kill; it does not exercise power-loss or torn-sector storage.

## 11. Guarantee ledger (provisional — to be filled from measurements)

Per the guarantee-documentation rule (`transaction-model.md` §8), the prototype must state
exactly what it provides. This ledger is **provisional** and mirrors `transaction-model.md`
§8.1; values are unverified until measured.

| Guarantee | Implemented? | Evidence required |
|-----------|--------------|-------------------|
| Atomicity (multi-record batch, scopes 1–3) | pending | crash-point tests |
| Durability (WAL + fsync) | pending | crash-after-commit recovery test |
| Snapshot isolation | pending | snapshot read tests across concurrent commits |
| Read-your-writes (session) | pending | session carry-forward test |
| **Serializability** | **not implemented (deferred)** | n/a |
| Distributed atomic commit | **not implemented (deferred)** | n/a |
| Multi-node isolation | **not implemented (deferred)** | n/a |

## 12. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Single-record commit p50/p95/p99 | pending | pending — prototype not yet implemented |
| Batch commit throughput | pending | pending — prototype not yet implemented |
| WAL append throughput | pending | pending — prototype not yet implemented |
| WAL bytes per commit | pending | pending — prototype not yet implemented |
| Recovery time (vs. WAL size) | pending | pending — prototype not yet implemented |
| Crash-recovery correctness (torn tail) | pending | pending — prototype not yet implemented |
| OCC abort rate (low/high contention) | pending | pending — prototype not yet implemented |
| Useful throughput under contention | pending | pending — prototype not yet implemented |
| Version-chain read cost | pending | pending — prototype not yet implemented |
| GC effectiveness / version growth | pending | pending — prototype not yet implemented |
| Write amplification | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §6 (transactional model), §11 Experiment 3, §12 (benchmarking), §14 (constraints).
- ADR-005 Transaction model — `docs/plans/decisions/ADR-005-transaction-model.md`.
- `docs/plans/architecture/transaction-model.md` — TXN-1..TXN-7, guarantee ledger §8.1.
- `docs/plans/architecture/storage-engine.md` §5.3, §7.1 — version chains, WAL layering.
- `docs/inspirations/foundationdb.md` §5–6, `tikv.md` §5/§9, `postgresql.md` §3/§5.
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
- Kung, H. T., Robinson, J. T. *On Optimistic Methods for Concurrency Control.* ACM TODS 1981.
- Mohan, C. et al. *ARIES: A Transaction Recovery Method...* ACM TODS 1992.
- redb — pure-Rust embedded KV store. https://github.com/cberner/redb
