# ReduntDB — Benchmark Conclusions

> Status: Phase 0 — documentation. **Conclusions are pending real measurements.** No
> benchmarks have been run and no prototypes are implemented, so this document asserts
> nothing about which approach is faster. It records the *questions* the benchmarks must
> answer, the benchmark that would answer each, and the current status of each question.

## 1. No premature conclusions

This file must not pick a winner before data exists (PLAN.md §14; overview §4). Specifically,
it does **not** claim and must never claim, absent measurements, that:

- one storage engine (redb / RocksDB / Fjall / custom LSM) is faster than another;
- UUIDv7 is faster or slower than ObjectId-like identifiers;
- incremental projection maintenance is faster than full recomputation for any given
  workload;
- keyset pagination is faster than offset pagination;
- any shard count or partition count scales better than another.

Each of these is a **hypothesis to be measured**, not a conclusion. Prototypes must exist and
must be run on a characterized host (`environment.md`) before any conclusion is drawn.

## 2. What the benchmarks must answer (PLAN.md §12, §13)

The benchmark program exists to resolve or explicitly defer the following questions:

1. **Storage engine choice** — how do redb, RocksDB, Fjall, and a custom engine compare on
   read throughput, write throughput, random reads, sequential writes, range scans,
   compaction, write amplification, memory, crash recovery, snapshot support, iterator
   performance, and operational complexity? (PLAN.md §9, §12.3)
2. **LSM-first vs B-tree-first** — which write/read trade-off holds for ReduntDB's workloads,
   and at which dataset sizes? (PLAN.md §13.2)
3. **UUIDv7 vs alternatives** — how do UUIDv7 and ObjectId-like IDs compare on storage
   overhead, index size, insert throughput, random vs ordered insertion, cache locality, and
   distributed partition behavior? (PLAN.md §4.1)
4. **Index write overhead** — what is the admitted cost of maintaining each index type, and
   does any index make reads faster while destroying write throughput? (PLAN.md §7.3)
5. **Incremental vs recompute projections** — for which relationship shapes (one-to-one,
   one-to-many, large fan-out, high-update sources, large child collections, multiple
   dependent projections) does incremental maintenance beat full recomputation, and by how
   much? (PLAN.md §5.4, §12.2; Experiment 4)
6. **Keyset vs offset pagination** — how do keyset cursors and offset pagination compare on
   latency and memory for large child collections? (PLAN.md §5.3; Experiment 5)
7. **Shard scaling** — how does throughput scale with thread/shard count, and where does
   contention appear? (PLAN.md §10.1; Experiment 6)
8. **Records moved on rebalance** — how many records must move when nodes join/leave under
   stable hashing vs `hash(key) % node_count`? (PLAN.md §8.2, §8.6; Experiment 7)

Additional questions follow directly from the dimensions in `methodology.md` §2 (WAL
throughput, recovery time, projection lag under each sync mode, write amplification).

## 3. Decision-gating table

Each architectural question is gated on a benchmark. Until the benchmark runs and produces
measured results, the status is `pending` and the decision remains open / provisional.

| Question | Benchmark that answers it | Status |
|----------|---------------------------|--------|
| Storage engine choice (redb vs RocksDB vs Fjall vs custom) | Exp1 + Exp3 across engines at matched durability (`results.md` §3–§4) | pending |
| LSM-first vs B-tree-first | Exp1 write/read/scan matrix across dataset tiers | pending |
| UUIDv7 vs ObjectId-like IDs | Exp1 insert-throughput + index-size + cache-locality runs | pending |
| Index write overhead | Exp2 index-update-overhead (write + N indexes) | pending |
| Incremental vs recompute projections | Exp4 incremental vs full-recompute | pending |
| Keyset vs offset pagination | Exp5 first/next/random page, indexed vs unindexed | pending |
| Shard scaling | Exp6 throughput-vs-thread-count scaling runs | pending |
| Records moved on rebalance | Exp7 node add/remove under stable hashing vs modulo | pending |
| WAL throughput / durability cost | Exp3 WAL throughput under matched fsync policies | pending |
| Recovery time | Exp3 crash-recovery timing | pending |
| Projection lag contract (ATOMIC/ASYNC/DEFERRED) | Exp4 lag measurement per sync mode | pending |

## 4. Placeholder for findings (once measured)

This section will hold the actual findings, each backed by a row in `results.md` and an
`ENV-ID` from `environment.md`. Nothing is recorded here yet.

| Finding | Evidence (results.md row / ENV-ID) | Confidence | Impacts ADR |
|---------|------------------------------------|------------|-------------|
| _(to be recorded after measured runs)_ | — | — | — |

Guidelines for populating §4:

- Record **facts** (what was measured) separately from **recommendations** (what to do),
  per PLAN.md §13.
- Report negative findings; a failed experiment that prevents an expensive mistake is a valid
  result (PLAN.md §19).
- Do not upgrade a provisional decision to final on the strength of a single unreplicated run.
- Any conclusion that depends on extrapolation beyond the measured dataset size must be
  labeled as an unverified projection (PLAN.md §12.2).

## 5. Current state of conclusions

- **No conclusions are yet supported by measurement.** All entries above are `pending`.
- The questions and gating table are stable; they will be answered only by real runs.
- When results arrive, this document will be updated to state what was found, with explicit
  links to the underlying measured rows.

## References

- PLAN.md §4.1 (IDs), §5.4 (projection maintenance), §5.3 (query-backed fields), §7.3 (index
  maintenance), §8.2/§8.6 (partitioning/rebalancing), §9 (storage engines), §10.1
  (shard-per-core), §12 (benchmarking), §13 (decision questions), §14, §19.
- `docs/plans/benchmarks/methodology.md` (dimensions, datasets, fairness).
- `docs/plans/benchmarks/environment.md` (host record).
- `docs/plans/benchmarks/results.md` (measured results — currently empty).
- `docs/plans/architecture/reduntdb-overview.md` §3 (ADR index).
