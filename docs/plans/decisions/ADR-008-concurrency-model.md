# ADR-008: Concurrency Model

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-008 |
| Title | Concurrency model — shard-per-core shared-nothing; sync local execution; async at the boundary |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-005 (transactions), ADR-006 (projections), ADR-007 (partitioning) |
| Supersedes | — |

## Context / Problem

A database with shared mutable state and per-object locks stops scaling as cores increase: lock
contention, cache-line bouncing, and cross-socket memory traffic dominate. ReduntDB must use
modern many-core, NUMA hardware efficiently (design principle #13) and avoid unnecessary
abstraction, allocations, copying, and synchronization overhead. The question is how to
structure execution so that **adding cores adds throughput** rather than flattening, while
keeping storage operations simple, local, and predictable (`PLAN.md` §3.6, §10.1, §13 Q33–Q37).

## Decision

1. **Shard-per-core, shared-nothing.** One shard per core; a shard owns its partitions, cache,
   and indexes; there is **no shared mutable state** between shards. A request for a partition
   executes on its owning shard.
2. **Synchronous local execution** for storage operations — run synchronously on the shard's
   thread; **never** spawn an async task per tiny storage op.
3. **Async (Tokio) only for the boundary:** networking, disk I/O offload, timers, and
   cross-shard/cross-node coordination.
4. **Bounded cross-shard queues** (backpressure) for shard-to-shard and runtime-to-shard
   handoffs — never unbounded.
5. **Batching** to amortize syscalls, `fsync`, and queue drains.
6. **NUMA-aware placement** of cores, memory, and owned partitions.
7. **Modular monolith**, not microservices: one process, one deployable, no mandatory network
   hop between query and storage (`PLAN.md` §14).

```
Database process (one OS process, one modular monolith)
  │
  ├── async runtime (Tokio): networking, timers, IO, cross-node coordination
  │        │  bounded channel per shard
  │        v
  ├── Shard 0  (pinned Core 0) ── owns: partitions, cache, indexes, state
  ├── Shard 1  (pinned Core 1) ── owns: partitions, cache, indexes, state
  └── ... one shard per available core
        shards never share mutable state; they talk via bounded message queues

request ──► runtime ──(bounded)──► owning shard ──► sync local exec ──► reply
                                        │
                                        └─(bounded)─► other shard (cross-partition work)
```

## Candidate Approaches Considered

| Dimension | Candidates | Chosen |
|-----------|-----------|--------|
| Core scaling | (a) shared-memory threads + locks; (b) shard-per-core shared-nothing; (c) process-per-core | **(b)** |
| Local execution | (a) async task per operation; (b) synchronous local with thread-per-shard | **(b)** |
| Async role | (a) "async everywhere"; (b) async only at the network/IO/coordination boundary | **(b)** |
| Inter-shard | (a) locks on shared state; (b) bounded message queues | **(b)** |
| Packaging | (a) microservices; (b) modular monolith | **(b)** |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **Shard-per-core (b)** | Eliminates lock contention and cache-line bouncing, so throughput grows with cores (the ScyllaDB model); each shard owns its memory/state; no cross-core invalidation on the hot path | A partition is bound to one shard, so cross-shard work must be messaged; balancing, pinning, and per-shard allocators add complexity |
| **Sync local exec (b)** | Simple, predictable, low-overhead; no async state machines or per-op task spawns on the hot path | A long task blocks its core (the Seastar cooperative-scheduling hazard); per-shard work must be bounded |
| **Async at boundary (b)** | Async costs confined to the few places that need it; the hot path stays synchronous | A clear async/sync seam and handoff to pinned shards must be designed |
| **Bounded queues (b)** | Backpressure instead of unbounded memory growth; a full queue slows the producer | Producers must tolerate backpressure and retry |
| **Modular monolith (b)** | In-process calls, no serialization on the internal hot path, one deployable, low ops complexity | Crates are a compile-time/ownership boundary only; discipline required to keep boundaries clean |
| Shared-memory + locks (a) | Familiar; simple sharing model | Contention + cache-line bouncing cap scaling — rejected |
| Microservices (a) | Independent deployment | Adds mandatory network hops + serialization (`PLAN.md` §14 forbids) — rejected |

## Performance Implications

- Throughput should scale roughly linearly with cores because there is no shared mutable state
  and no lock contention on hot data.
- Pinning + NUMA locality keep hot data in a core's cache and avoid cross-socket traffic;
  per-shard allocators/arenas avoid a globally-contended heap.
- Batching amortizes per-operation overhead (syscalls, `fsync`, queue drains).
- The main risk is a **long task blocking a shard**; heavy background work (compaction, large
  backfills, snapshot transfer) must be bounded and scheduled carefully. Projection workers
  (ADR-006 ASYNC/DEFERRED) are asynchronous work confined to the boundary.
- No throughput numbers are claimed; they are a Phase 0 §12 benchmark deliverable.

## Operational Implications

- One shard owns a partition's mutable state (ADR-007); requests for that partition are routed
  to and executed on that shard.
- The async runtime is the single seam for network/IO/coordination; how it hands work to pinned
  shards must be specified (single Tokio runtime vs one per shard).
- CPU affinity (`core_affinity` / `sched_setaffinity`) must prevent the scheduler from migrating
  a shard's hot tasks.
- Bounded queues require a backpressure strategy; heavy background work must be rate-limited so
  it cannot starve interactive traffic.

## Recommendation and Rationale

Adopt **shard-per-core, shared-nothing** with **synchronous local storage execution**, **async
(Tokio) reserved for network/IO/cross-shard coordination only**, **bounded cross-shard queues**,
**batching**, **NUMA-aware placement**, and a **modular monolith** (no microservices). Rationale:
this is the canonical ADR-008 model, explicitly aimed at the ScyllaDB/Seastar architecture, and
it is the mechanism by which ReduntDB realizes design principle #13 (efficient multicore
execution) while avoiding unnecessary synchronization overhead. Async is confined to the
boundary precisely because an async task per tiny storage op would add overhead and complexity
for no benefit.

## Confidence Level

**High** for the overall model — it is research-validated at scale by ScyllaDB/Seastar and is
mandated by the canonical overview. **Medium** for the concrete runtime shape (single Tokio
runtime vs one per shard and the handoff to pinned shards), the core-affinity mechanism, and the
shard↔partition mapping (contiguous VP range vs hashed subset), which are open questions in
`rust-architecture.md` §9 to be resolved by prototyping and Exp.6. The key **assumption** is
that per-shard work can be kept bounded so no shard is starved by a long task.

## Evidence and References

- `docs/plans/architecture/rust-architecture.md` §5 (shard-per-core) and §9 (open questions) — the
  decision-support doc for this ADR.
- `docs/plans/architecture/reduntdb-overview.md` §3.6 (ADR-008) — canonical decision.
- `docs/inspirations/scylladb.md` §6 (shard-per-core, Seastar, NUMA, bounded queues) — the template
  for this model; §11 records the corrections ReduntDB makes.
- All performance statements here are **structural expectations, not measurements**.

## Finality and Revisit Triggers

**Provisional (Phase 0).** Revisit when any of:

- Exp.6 concurrency measurements show the model does or does not scale with cores.
- Evidence that long background tasks starve interactive traffic, prompting more aggressive
  scheduling/offload.
- Resolution of the runtime-shape and shard↔partition-mapping open questions.
- Any proposal to split a subsystem out of the modular monolith, which must clear the "no
  microservices" boundary (`PLAN.md` §14).
- No benchmark may be quoted as fact until reproduced per `docs/plans/benchmarks/*`.

## Consequences

**Positive:** scalable multicore throughput; no lock contention on hot data; predictable,
low-overhead local execution; a clean async/sync seam; low operational complexity via a single
deployable.

**Negative:** partitions are bound to shards, so cross-shard work is message-passed and must be
bounded/back-pressured; long tasks can block a core if not carefully bounded; pinning, NUMA
placement, and per-shard allocators add design and operational care; the runtime shape is not
yet fixed.

## References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` §3.6 (ADR-008, canonical).
- ReduntDB `docs/plans/architecture/rust-architecture.md`; `docs/inspirations/scylladb.md`.
- ScyllaDB — *Shard-per-Core Architecture.*
  https://www.scylladb.com/product/technology/shard-per-core-architecture/
- Seastar — the shared-nothing asynchronous framework. https://seastar.io/
- Tokio — async runtime. https://github.com/tokio-rs/tokio
- Crossbeam — bounded/lock-free queues. https://github.com/crossbeam-rs/crossbeam
- The Rust Performance Book. https://nnethercote.github.io/perf-book/
