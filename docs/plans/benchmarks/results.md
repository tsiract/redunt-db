# ReduntDB — Benchmark Results

> ## Measured results exist for Experiment 1 and Experiment 2 only.
> The first real run — **record storage (redb vs in-memory) and indexing** — is recorded in
> **§3** under `ENV-ID env-phase0-2026-12-16-a` (`environment.md`). All other experiment rows
> below remain `pending` (not run). Nothing in this file is estimated or borrowed from another
> system; the template tables (§4–§11) still carry `pending`/`—` for every unrun workload.

## 1. No-fabrication policy

This file reports **measured** results only (PLAN.md §12.3, §14; overview §4). The following
are explicitly forbidden here:

- reporting theoretical or expected performance as if it were measured;
- estimating, extrapolating, or interpolating values that were not observed;
- borrowing numbers from other databases or from vendor documentation and presenting them as
  ReduntDB results;
- filling cells with plausible-looking placeholders.

Until prototypes exist and are run on a characterized host (`environment.md`), every cell
stays `pending` / `—`. When real runs occur, results are appended with a link to the exact
command, commit hash, configuration, and `ENV-ID`.

## 2. How to read this file

Each row is one `(experiment, workload, dataset, engine/config)` combination. Columns match
`methodology.md` §3: `Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 |
Throughput | Notes`. A row may only be populated from a recorded run; incomplete runs stay
`pending`.

## 3. Core operations (Experiment 1 — Record Storage)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp1 | insert (single) | 10k | redb / release | pending | pending | pending | pending | not run |
| Exp1 | insert (single) | 100k | redb / release | pending | pending | pending | pending | not run |
| Exp1 | insert (single) | 1M | redb / release | pending | pending | pending | pending | not run |
| Exp1 | insert (single) | 10M | redb / release | — | — | — | — | hardware-dependent |
| Exp1 | read by ID | 10k | redb / release | pending | pending | pending | pending | not run |
| Exp1 | read by ID | 100k | redb / release | pending | pending | pending | pending | not run |
| Exp1 | read by ID | 1M | redb / release | pending | pending | pending | pending | not run |
| Exp1 | update | 1M | redb / release | pending | pending | pending | pending | not run |
| Exp1 | delete | 1M | redb / release | pending | pending | pending | pending | not run |
| Exp1 | batch insert | 1M | redb / release | pending | pending | pending | pending | batch size TBD |

## 4. Comparison engines (Experiment 1 — fair comparison)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp1 | insert (single) | 1M | RocksDB / matched durability | pending | pending | pending | pending | not run |
| Exp1 | insert (single) | 1M | Fjall / matched durability | pending | pending | pending | pending | not run |
| Exp1 | insert (single) | 1M | SQLite / matched durability | pending | pending | pending | pending | not run |

## 5. Indexing (Experiment 2)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp2 | random lookup | 1M | hash index | pending | pending | pending | pending | not run |
| Exp2 | ordered lookup | 1M | B-tree index | pending | pending | pending | pending | not run |
| Exp2 | range scan | 1M | B-tree index | pending | pending | pending | pending | scan width TBD |
| Exp2 | composite filter | 1M | composite index | pending | pending | pending | pending | not run |
| Exp2 | indexed vs unindexed | 1M | — | — | — | — | — | not run |
| Exp2 | index update overhead | 1M | write + N indexes | pending | pending | pending | pending | N TBD |

## 6. Transactions and WAL (Experiment 3)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp3 | WAL throughput | — | fsync policy TBD | pending | pending | pending | pending | not run |
| Exp3 | commit (atomic batch) | 1M | snapshot isolation | pending | pending | pending | pending | not run |
| Exp3 | abort | — | optimistic CC | pending | pending | pending | pending | not run |
| Exp3 | crash recovery time | 1M | WAL replay | — | — | — | — | recovery time TBD |

## 7. Projections (Experiment 4)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp4 | initial backfill | 100k | order_flat | pending | pending | pending | pending | not run |
| Exp4 | incremental update | 100k | one-to-one | pending | pending | pending | pending | not run |
| Exp4 | incremental update | 100k | one-to-many | pending | pending | pending | pending | not run |
| Exp4 | incremental update | 100k | large fan-out | pending | pending | pending | pending | not run |
| Exp4 | incremental update | 100k | high-update source | pending | pending | pending | pending | not run |
| Exp4 | incremental vs recompute | 100k | — | — | — | — | — | not run |
| Exp4 | projection lag | 100k | SYNC ASYNC | pending | pending | pending | pending | not run |
| Exp4 | projection lag | 100k | SYNC DEFERRED | pending | pending | pending | pending | not run |
| Exp4 | multi dependent projections | 100k | N projections | pending | pending | pending | pending | N TBD |

## 8. Query-backed fields (Experiment 5)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp5 | first page (100) | 1M children | indexed keyset | pending | pending | pending | pending | not run |
| Exp5 | next page (100) | 1M children | indexed keyset | pending | pending | pending | pending | not run |
| Exp5 | random page | 1M children | indexed keyset | pending | pending | pending | pending | not run |
| Exp5 | indexed vs unindexed | 1M children | — | — | — | — | — | not run |

## 9. Concurrency (Experiment 6)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp6 | multi-writer | 1M | thread count TBD | pending | pending | pending | pending | not run |
| Exp6 | multi-reader | 1M | thread count TBD | pending | pending | pending | pending | not run |
| Exp6 | read/write contention | 1M | thread count TBD | pending | pending | pending | pending | not run |
| Exp6 | shard-per-core scaling | 1M | 1..N cores | pending | pending | pending | pending | not run |

## 10. Partitioning (Experiment 7)

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp7 | records moved on node add | — | stable hashing | — | — | — | pending | not run |
| Exp7 | records moved on node remove | — | stable hashing | — | — | — | pending | not run |
| Exp7 | vs hash % node_count | — | naive hashing | — | — | — | pending | not run |

## 11. Resource / overhead measurements

| Metric | Dataset | Engine/Config | Value | Notes |
|--------|---------|---------------|-------|-------|
| index size | 1M | — | pending | not measured |
| storage size | 1M | redb | pending | not measured |
| memory consumption (RSS) | 1M | redb | pending | not measured |
| CPU utilization | 1M | — | pending | not measured |
| allocation count | 1M | — | pending | not measured |
| write amplification | 1M | — | pending | not measured |

## 12. Populating this file

When prototypes are implemented and run:

1. Run the benchmark on a frozen, characterized host (`environment.md`).
2. Record exact command, commit hash, config, and `ENV-ID`.
3. Replace the corresponding `pending` / `—` cells with the measured values.
4. Keep `methodology.md` §5 fairness caveats visible for any comparison row.
5. Never back-fill cells from expectation or from another system's published numbers.

## References

- PLAN.md §11 (experiments), §12 (benchmarking), §12.1–§12.3, §14.
- `docs/plans/benchmarks/methodology.md` (dimensions, report format, fairness).
- `docs/plans/benchmarks/environment.md` (host record template).
- `docs/plans/experiments/*` (per-experiment designs).
