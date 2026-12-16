# ReduntDB — Experiment 6: Concurrency

> **Experiment number:** 6 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 6, §10.1, §12.1; ADR-008;
> `docs/plans/architecture/rust-architecture.md` §5, `docs/plans/architecture/query-execution.md` §6 (QE-5).
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (`PLAN.md` §12.3, §14).

## 1. Objective

Build a small concurrency prototype to validate the **shard-per-core, shared-nothing** execution
model (ADR-008): multiple writers and readers over an in-memory working set, with **bounded
message queues** between shards and **batch writes**, and measure how throughput scales and how
latency (p50/p95/p99) behaves as thread/core count grows — compared against a **lock-based**
shared store.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** eliminating shared mutable state — one shard per core owning its keys
with cross-shard handoffs over bounded queues — removes lock contention and cache-line bouncing,
so throughput grows **near-linearly with cores** (until hardware limits), whereas a single shared
store guarded by a lock **plateaus and then declines** under contention.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | The shard-per-core model may not actually remove contention (hidden shared state: allocator, false sharing) | ADR-008; `rust-architecture.md` §5.3 |
| R2 | Bounded queues may cause excessive backpressure and heavy latency tails under saturation | `rust-architecture.md` §5.2 |
| R3 | Hot keys concentrate load on one shard, capping scaling regardless of core count | ADR-007 §6 (hotspot) |
| R4 | Cross-shard coordination may reintroduce serialization on the hot path | `query-execution.md` §6 (QE-5) |
| R5 | Batching may improve throughput but worsen per-op latency (a trade-off, not a free win) | ADR-008 "batch processing" |

## 3. Features to implement (`PLAN.md` §11 Exp.6)

| # | Feature | Notes |
|---|---------|-------|
| 1 | Multiple writers | Concurrent write-only workload |
| 2 | Multiple readers | Concurrent read-only workload |
| 3 | Read/write contention | Mixed read/write workload |
| 4 | Lock contention | Part of the **baseline** model (shared store + lock) |
| 5 | Shard-per-core execution | One shard per core; keys owned by exactly one shard (ADR-008) |
| 6 | Bounded message queues | Cross-shard/runtime→shard handoffs use **bounded** channels |
| 7 | Batch writes | Group writes to amortize per-op overhead |

Two execution architectures are prototyped for comparison: **(A)** a single shared in-memory
store guarded by a `Mutex`/`RwLock`; **(B)** shard-per-core, shared-nothing, one bounded queue
per shard, requests routed to the owning shard by key.

## 4. Test / scenario procedure

1. Build an in-memory key/value working set of the size in §6, partitioned across shards by key.
2. Implement architecture **(A)** (shared store + lock) and architecture **(B)** (shard-per-core,
   bounded queue per shard, batch drain).
3. Run three workloads — read-only, write-only, mixed read/write — under architecture (A).
4. Repeat the same three workloads under architecture (B).
5. Sweep thread/core counts `1, 2, 4, 8, ...` up to the available physical cores (`PLAN.md` §11).
6. For each (architecture × workload × thread-count) measure throughput and latency percentiles.
7. Vary the write **batch size** (single vs. batched) and record throughput and per-op latency
   (R5).
8. Vary the **queue bound**; record backpressure events and latency tails (R2).
9. Add a deliberately **hot-key** workload that routes many requests to one shard; record the
   scaling ceiling it imposes (R3).
10. Record per-core CPU utilisation to confirm shards actually run pinned and balanced.
11. Record raw results under `docs/plans/benchmarks/`; do not summarize away the configuration.

## 5. What will be measured

- Throughput (ops/sec): read-only, write-only, mixed — at each thread/core count.
- **Scaling efficiency** vs. ideal linear scaling (throughput(N) / (N × throughput(1))).
- Latency p50, p95, p99 and max for reads and writes (`PLAN.md` §12.1).
- Lock contention in architecture (A): lock wait time / acquisition failures.
- Queue occupancy and **backpressure events** per shard; throughput lost to a full queue.
- CPU utilisation per core (are shards pinned and balanced?).
- Batch-size effect on throughput and on per-op latency (R5).
- Tail latency under saturation; whether throughput saturates then declines.
- Hot-key scaling ceiling (R3).

## 6. Datasets and scale targets

| Dataset | Working set | Purpose |
|---------|-------------|---------|
| D-S | 10,000 records | fast iteration, correctness |
| D-M | 100,000 records | stable scaling signal |
| D-L | 1,000,000 records | realistic working-set pressure |

Key distributions: **uniform** and **skewed** (Zipf-like, to concentrate a hot key). Thread/core
sweep target: up to the number of physical cores on the test machine. This is an in-memory
execution-model experiment; do not extrapolate to durable-storage numbers (`PLAN.md` §12.2).

## 7. Comparison baselines

- **Primary comparison:** lock-based shared store (A) **vs.** shard-per-core / bounded-queue (B).
- **Single-threaded baseline:** throughput(1) as the scaling reference point.
- **Write-path variants:** single write vs. batched write, under both architectures.
- **External reference (where practical):** a mature embedded KV (e.g. RocksDB) under an
  equivalent concurrent workload; if it cannot be performed, document why (`PLAN.md` §12.3).
- **Fairness rules:** equivalent dataset sizes, key distributions, durability settings, and
  query patterns across all variants; never compare a durable path against an unsafe one.

## 8. Method and tooling

- **Harness:** a custom multi-threaded runner using `crossbeam` scoped threads and `crossbeam`
  bounded channels for shard queues; `Rayon` only for offline data-parallel setup, never on the
  hot path (`rust-architecture.md` §6).
- **Correctness:** `loom` for model-checking the queue/shard-handoff internals; unit + integration
  tests per `PLAN.md` §16.
- **Instrumentation:** `tracing` + `metrics` for throughput/latency/queue depth; `perf`/flamegraph
  for contention hotspots; OS-level CPU/RSS sampling.
- **Reporting:** record p50/p95/p99, throughput, scaling efficiency, dataset size, hardware
  (socket/NUMA layout), OS, Rust version, dependency versions, and configuration (`PLAN.md` §12.1).
- Nothing here is executed by this document — it describes *how* it will be run.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** architecture (A) plateaus and may decline above a contention
  threshold; architecture (B) scales near-linearly until hardware limits; bounded queues trade a
  little throughput for bounded memory and a controlled tail; batching raises write throughput at
  some per-op latency cost; a hot key alone caps scaling (sharding cannot split one key).
- **What would falsify the hypothesis:**
  - (B) does **not** outperform (A) at high core counts.
  - (B) scaling is sublinear due to **unexpected shared state** (allocator, false sharing) or
    cross-shard serialization (R1, R4).
  - Bounded queues cause collapse rather than graceful backpressure (R2).
  - The hot-key ceiling arrives at implausibly low concurrency (R3).
- A negative result is valuable (`PLAN.md` §19) and would force reconsideration of the ADR-008
  execution model.

## 10. Risks and limitations of the prototype

- **In-memory microbenchmark.** No real storage, WAL, or `fsync`; results characterise the
  *execution model only*, not durable throughput.
- **Sandbox constraints.** CPU pinning (`sched_setaffinity`) and NUMA placement may not be fully
  controllable in the test environment; if not, affinity is documented as not exercised.
- **Async boundary not included.** Tokio is used only for network/IO/coordination (ADR-008); this
  prototype isolates the sync-shard model and does not measure the async boundary.
- **Hot key is a data-model problem**, not a scheduling one; the prototype exposes it rather than
  solving it (bucketing lives in ADR-007 / Experiment 7).
- Results are not extrapolated to production cluster scale (`PLAN.md` §12.2).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Read throughput vs. thread count | pending | pending — prototype not yet implemented |
| Write throughput vs. thread count | pending | pending — prototype not yet implemented |
| Mixed workload throughput | pending | pending — prototype not yet implemented |
| Scaling efficiency (B vs. ideal) | pending | pending — prototype not yet implemented |
| Scaling efficiency (A vs. ideal) | pending | pending — prototype not yet implemented |
| Read latency p50/p95/p99 | pending | pending — prototype not yet implemented |
| Write latency p50/p95/p99 | pending | pending — prototype not yet implemented |
| Lock wait time (architecture A) | pending | pending — prototype not yet implemented |
| Backpressure events / queue depth (B) | pending | pending — prototype not yet implemented |
| Batch-size effect on throughput/latency | pending | pending — prototype not yet implemented |
| Tail latency under saturation | pending | pending — prototype not yet implemented |
| Hot-key scaling ceiling | pending | pending — prototype not yet implemented |
| CPU utilisation per core | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §10.1, §11 Experiment 6, §12 (benchmarking), §14 (constraints), §16 (dev standards).
- `docs/plans/architecture/reduntdb-overview.md` — ADR-008 (concurrency model).
- `docs/plans/architecture/rust-architecture.md` §5 — shard-per-core topology and rules.
- `docs/plans/architecture/query-execution.md` §6 — QE-5 shard-per-core execution interaction.
- `docs/inspirations/scylladb.md` — shard-per-core, Seastar, cooperative-scheduling caveat.
- ScyllaDB — *Shard-per-Core Architecture.* https://www.scylladb.com/product/technology/shard-per-core-architecture/
- Seastar — shared-nothing asynchronous framework. https://seastar.io/
- Crossbeam — bounded channels / scoped threads. https://github.com/crossbeam-rs/crossbeam
- Loom — concurrency model checker. https://github.com/tokio-rs/loom
- Criterion.rs — statistics-driven benchmarking. https://github.com/bheisler/criterion.rs
