# ReduntDB — Experiment 8: Replication Feasibility

> **Experiment number:** 8 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 8, §8.5, §12.1; ADR-005, ADR-007;
> `docs/plans/architecture/replication.md`, `docs/plans/architecture/recovery.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (`PLAN.md` §12.3, §14).

## 1. Objective

**Study and prototype a minimal replication workflow** to establish feasibility and its
architectural implications: WAL shipping, integration with an **established Raft library** (not a
custom consensus implementation), snapshot transfer, leader/follower behaviour, and recovery after
leader failure — and to document the **performance cost** of quorum-replicated writes.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** a per-partition Raft group with replication factor 3 (ADR-007) can be
layered over ReduntDB's ordered-KV storage primitives using an existing library, providing durable,
quorum-committed writes, bounded-stale follower reads, snapshot-based catch-up, and correct recovery
after leader failure — at the cost of **one network round trip plus a majority fsync** per commit,
i.e. replication is **not "almost free."**

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | The storage substrate may not behave as a deterministic Raft state machine (apply/commit cleanliness) | `replication.md` §3, §5 |
| R2 | The Raft log and the storage WAL may duplicate work (double fsync / write amplification) | `replication.md` §3 (open question) |
| R3 | Snapshot transfer may be prohibitively expensive or unable to rebuild committed MVCC + index state | `replication.md` §5 |
| R4 | Recovery after leader failure may lose committed data or stall for too long | `replication.md` §7, §8 |
| R5 | The chosen library's model (async, membership, snapshots) may not fit ReduntDB's boundaries | `replication.md` §14; `rust-architecture.md` §9 |

## 3. Features to implement (`PLAN.md` §11 Exp.8)

| # | Feature | Notes |
|---|---------|-------|
| 1 | WAL shipping | The Raft log **is** the replicated write-ahead log (`replication.md` §3) |
| 2 | Raft integration | Use an **established** library (candidate OpenRaft or `etcd-io/raft`); do **not** write consensus |
| 3 | Snapshot transfer | Log compaction + `InstallSnapshot` for a lagging follower (ADR-007) |
| 4 | Leader/follower behaviour | Leader-based writes; leader/lease reads; bounded-stale follower reads |
| 5 | Recovery after leader failure | Kill the leader; observe election; verify no committed data loss |

**Scope:** **one** Raft group (a single partition) on three local nodes. No cluster-scale
replication, no cross-partition atomicity, no distributed transactions (`PLAN.md` §14).

## 4. Test / scenario procedure

1. **Select and vet** an established Raft library: review maintenance status, licence, feature set
   (pre-vote, snapshots, membership changes), and API/model fit (`replication.md` §14).
2. Define a **minimal deterministic state machine**: an ordered-KV / record store fed only by
   committed Raft entries, reusing the same storage primitives as ordinary records (`PLAN.md` §9.1).
3. Stand up a **3-node group** as three local processes forming one Raft group for a single
   partition.
4. **WAL shipping.** Client writes go to the leader, which appends a log entry (the replicated WAL)
   and fsyncs; followers replicate and fsync before acknowledging; on quorum the entry commits and
   applies to the state machine.
5. Measure replicated write latency/throughput and compare with a **single-node durable,
   non-replicated** write (the quorum-write tax).
6. **Leader/follower behaviour.** Confirm writes sent to a follower are redirected; confirm a
   follower serves a read at a committed `CommitTs` and **reports its staleness**.
7. **Snapshot transfer.** Force a follower to fall behind past the log-compaction point; trigger
   `InstallSnapshot`; verify the follower rebuilds exactly the committed state and resumes
   incremental catch-up.
8. **Recovery after leader failure.** Kill the leader; observe an election; verify that no committed
   entry is lost and the group resumes writes; record the failover pause.
9. **Availability boundary.** Fail one follower (quorum still available → writes continue), then
   fail a second (quorum lost → writes block); document the boundary.
10. **Architectural implications.** Examine single-log vs. separate-WAL (double fsync), the snapshot
    format, and how projections behave under replication (deterministic replay vs. leader-only).
11. Record raw results under `docs/plans/benchmarks/`; do not summarize away the configuration.

## 5. What will be measured

- Replicated write latency (p50/p95/p99) **vs.** a single-node durable write — the quorum-write tax.
- Write throughput (entries/sec) with and without **batching/pipelining**.
- Fsync count per commit (single-log vs. separate-WAL) (R2).
- **Failover / election time** after leader failure (R4).
- **Snapshot transfer** time and bytes; follower catch-up time after snapshot (R3).
- Log compaction frequency and log size.
- Follower-read staleness (replication/apply lag) at a reported `CommitTs`.
- CPU and memory per node; network bytes per commit.
- Recovery correctness: no committed entry lost after leader failure (R4).

## 6. Datasets and scale targets

| Dimension | Value | Purpose |
|-----------|-------|---------|
| Nodes | 3 (one Raft group, RF=3) | quorum behaviour, failover |
| Workload | ordered-KV / record put/get | the replicated state machine |
| Log volume | large enough to force ≥ 1 **snapshot transfer** | exercise compaction + `InstallSnapshot` |
| Key space | ~100,000–1,000,000 entries (candidate) | realistic log/compaction pressure |

Local loopback networking; this is a **single-group feasibility** test and is **not** extrapolated
to multi-partition or geo-distributed clusters (`PLAN.md` §12.2; `replication.md` §12).

## 7. Comparison baselines

- **Primary comparison:** replicated (quorum) write **vs.** single-node durable write — the honest
  measure of "replication is not free" (`replication.md` §12).
- **Write-path variants:** unbatched vs. batched/pipelined commits (amortising one round trip).
- **Log layout variants:** single log (Raft log = WAL) vs. separate storage WAL (R2).
- **Reference systems (documented, not fabricated):** CockroachDB / TiKV / YugabyteDB quorum-write
  costs, cited as external context — never presented as ReduntDB measurements.
- **Fairness rules:** equivalent durability (fsync), dataset, and workloads across variants; never
  compare a durable replicated path against an unsafe single write (`PLAN.md` §12.3).

## 8. Method and tooling

- **Consensus:** an **established** Raft library (candidate **OpenRaft** or `etcd-io/raft`);
  writing a full consensus algorithm is explicitly out of scope (`PLAN.md` §11 Exp.8, §14).
- **Harness:** three local processes over loopback; a scripted leader-kill and lag-injection driver.
- **Correctness:** invariant checks that no committed entry is lost across failover and snapshot
  restore; unit + integration tests per `PLAN.md` §16.
- **Instrumentation:** `tracing` + `metrics` for commit latency, log index, apply lag, snapshot
  bytes, election terms; OS-level CPU/RSS sampling.
- **Reporting:** record p50/p95/p99, throughput, failover time, snapshot bytes, dataset size,
  hardware, OS, Rust version, dependency versions, durability settings, and configuration
  (`PLAN.md` §12.1).
- Nothing here is executed by this document — it describes *how* it will be run.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** replicated writes cost roughly one round trip plus a majority
  fsync over a single-node durable write; batching/pipelining amortise that cost; a leader failure
  pauses only this group and loses no committed data; snapshot transfer is expensive but bounded and
  correctly rebuilds state; recovery is correct.
- **What would falsify the hypothesis:**
  - The substrate cannot act as a **deterministic state machine** (R1).
  - **Committed data is lost** after leader failure, or recovery stalls unboundedly (R4) — a
    correctness failure, not a tuning issue.
  - Snapshot transfer cannot rebuild committed MVCC + index state (R3).
  - Log/WAL duplication makes the write cost pathological with no available remedy (R2).
  - The library cannot be integrated within the architectural boundaries (R5).
- A negative result is valuable (`PLAN.md` §19) and would force a change to ADR-007 or the storage
  substrate interaction.

## 10. Risks and limitations of the prototype

- **Single group.** One partition, one Raft group; no multi-partition coordination, no 2PC, no
  distributed transactions (`PLAN.md` §14; `replication.md` §10).
- **Loopback network.** No real network partitions, no hardware failures, no cross-failure-domain
  RTT — latency figures do **not** represent cross-zone/cross-region deployment.
- **Library-dependent timing.** Election timeouts and lease behaviour are sensitive to the chosen
  library and host; only one library may be evaluated in the prototype.
- **Projection interaction is analysed, not fully built.** Deterministic-replay vs. leader-only
  projection maintenance (R2/R3 of `replication.md` §13) is documented as an implication.
- **No cross-partition atomicity** exists in Phase 1; any client-visible non-atomicity across
  partitions must be documented, not hidden (`replication.md` §11).
- Results are not extrapolated to production cluster scale (`PLAN.md` §12.2).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Replicated write latency p50/p95/p99 | pending | pending — prototype not yet implemented |
| Single-node durable write latency (baseline) | pending | pending — prototype not yet implemented |
| Quorum-write tax (replicated vs. single) | pending | pending — prototype not yet implemented |
| Write throughput (unbatched) | pending | pending — prototype not yet implemented |
| Write throughput (batched/pipelined) | pending | pending — prototype not yet implemented |
| Fsync count per commit (single vs. double log) | pending | pending — prototype not yet implemented |
| Failover / election time | pending | pending — prototype not yet implemented |
| Snapshot transfer time and bytes | pending | pending — prototype not yet implemented |
| Follower catch-up time after snapshot | pending | pending — prototype not yet implemented |
| Follower-read staleness (apply lag) | pending | pending — prototype not yet implemented |
| Committed-data loss on leader failure | pending | pending — prototype not yet implemented |
| CPU/memory per node | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §8.5, §11 Experiment 8, §12 (benchmarking), §14 (constraints), §16 (dev standards).
- `docs/plans/architecture/reduntdb-overview.md` — ADR-005 (transactions), ADR-007 (partitioning).
- `docs/plans/architecture/replication.md` — per-partition Raft, WAL shipping, snapshots, recovery, cost.
- `docs/plans/architecture/recovery.md` — local crash recovery composed with replication recovery.
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm (Raft)*, USENIX ATC 2014.
  https://raft.github.io/
- Ongaro, D. *Consensus: Bridging Theory and Practice* (Raft dissertation — snapshots, pre-vote, membership), 2014.
  https://web.stanford.edu/~ouster/cgi-bin/papers/OngaroPhD.pdf
- Taft, R. et al. *CockroachDB: The Resilient Geo-Distributed SQL Database*, SIGMOD 2020.
  https://dl.acm.org/doi/10.1145/3318464.3386134
- TiKV documentation (multi-Raft, Regions, Placement Driver). https://tikv.org/docs/
- YugabyteDB architecture (tablets, Raft, masters/tservers). https://docs.yugabyte.com/preview/architecture/
- OpenRaft. https://github.com/databendlabs/openraft · `etcd-io/raft`. https://github.com/etcd-io/raft
