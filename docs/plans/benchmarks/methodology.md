# ReduntDB — Benchmark Methodology

> Status: Phase 0 — documentation. **No measurements exist yet.** This document defines
> *how* ReduntDB prototypes will be benchmarked. It follows PLAN.md §12 (Performance
> Benchmarking) and §14 (What Phase 0 Must NOT Do), and stays consistent with
> `docs/plans/architecture/reduntdb-overview.md`.
>
> **No-fabrication policy (PLAN.md §12.3, §14; overview §4):** benchmark numbers must come
> from real, executed runs. Theoretical or expected performance must never be reported as
> measured performance. Every results cell in `results.md` is `pending` / `—` until a run
> actually produces it.

## 1. Purpose

Performance is a primary architectural concern, so ReduntDB will not be optimized on
intuition (PLAN.md §12). This methodology exists to make results **repeatable**, **fair**,
and **honest**: the same inputs must reproduce the same measurements, comparisons must use
equivalent conditions, and every claim must trace to a recorded run. The companion files are
`environment.md` (the measurement host record), `results.md` (measured data, currently empty),
and `conclusions.md` (what the data will eventually decide).

## 2. Benchmark dimensions (PLAN.md §12.1)

Each prototype experiment (`docs/plans/experiments/*`) maps onto the dimensions below. Dimensions
are measured per workload and per dataset size, and are reported with the statistics in §3.

| # | Dimension | Unit | Notes |
|---|-----------|------|-------|
| 1 | Records inserted per second | ops/s | single-record inserts |
| 2 | Records read per second | ops/s | point reads by ID |
| 3 | Records updated per second | ops/s | in-place logical update |
| 4 | Records deleted per second | ops/s | logical delete / tombstone |
| 5 | Batch write throughput | ops/s, MB/s | batch sizes recorded per run |
| 6 | Random read latency | µs | recorded with §3 percentiles |
| 7 | Indexed query latency | µs | equality + range, per index type |
| 8 | Range scan throughput | rows/s | recorded with scan width |
| 9 | Projection maintenance throughput | updates/s | incremental vs recompute |
| 10 | Projection lag | ms / updates | under SYNC ATOMIC / ASYNC / DEFERRED |
| 11 | WAL throughput | ops/s, MB/s | fsync policy recorded |
| 12 | Recovery time | s | from simulated crash to consistent state |
| 13 | Index size | bytes | on-disk, per index and total |
| 14 | Storage size | bytes | on-disk, per dataset |
| 15 | Memory consumption | bytes | RSS and, where available, allocator totals |
| 16 | CPU utilization | % / cores | per-shard and total |
| 17 | Allocation count | count | "where practical", via an allocator hook |
| 18 | Write amplification | ratio | logical bytes written ÷ physical bytes written |

Dimensions 13–18 are **resource/overhead** measurements; 1–12 are **throughput/latency**
measurements. A run records the dimensions it actually exercises; dimensions not exercised
are reported as `not measured`, never estimated.

## 3. Report format (PLAN.md §12.1)

Every recorded run is reported as a row with the following fields:

- **Latency percentiles:** `p50`, `p95`, `p99`, and `max` *where meaningful*. For throughput
  workloads the percentiles describe per-operation latency; for scan workloads they describe
  per-scan latency. `max` is reported only when the sample count makes it meaningful, and
  outliers that appear to be artifacts (e.g. a single scheduler stall) are annotated, not
  silently dropped.
- **Throughput:** ops/s (and MB/s for I/O-bound dimensions).
- **Dataset size:** exact record count for the run.
- **Hardware:** sourced from the `environment.md` record for the run's host.
- **Operating system / kernel.**
- **Rust toolchain version:** `rustc --version`, plus edition and target triple.
- **Dependency versions:** every measured dependency at the commit used for the run.
- **Benchmark configuration:** batch size, thread count, durability/fsync policy, warmup,
  repetitions, dataset generator seed, and any engine tuning parameters.

A result without all of the above is treated as **incomplete** and must not be cited.

## 4. Datasets (PLAN.md §12.2)

Runs use multiple dataset sizes so that scaling behavior is observed, not assumed:

| Tier | Records | Intent |
|------|---------|--------|
| S | 10,000 | fast smoke / regression runs |
| M | 100,000 | mid-size behavior |
| L | 1,000,000 | realistic working set |
| XL | 10,000,000 | only **where hardware permits** |

Projection scenarios are benchmarked separately and include:

- small **one-to-one** relationships;
- **one-to-many** relationships;
- **large fan-out** relationships (one source record → many projection records);
- **high-update source records** (hot sources updated frequently);
- **large child collections** (query-backed / paginated access, never embedded);
- **multiple dependent projections** off the same source (shared lineage, N maintainers).

> **Anti-extrapolation rule (PLAN.md §12.2):** do not extrapolate results from 10,000 records
> to 100 million records. Scaling claims require an actual run at the size being claimed, or
> must be labeled as an unverified projection.

## 5. Fairness rules for comparisons (PLAN.md §12.3)

When comparing a ReduntDB prototype against another engine (redb, RocksDB, Fjall, PostgreSQL,
MongoDB, SQLite, Materialize), the comparison uses **equivalent**:

- hardware (same host, same power/thermal state);
- dataset sizes;
- data types;
- indexes (same indexed fields and index types);
- durability settings (same fsync / commit policy);
- query patterns (same access shapes and concurrency);
- transaction guarantees (same isolation and atomicity).

> Do **not** compare a durable, transactional write against a non-durable or non-transactional
> write and declare the latter faster. If the durability or isolation differs, it must be
> stated explicitly and the comparison labeled non-equivalent.

If a comparison cannot be performed (missing binding, license, unsupported feature, hardware
limit), that is documented **with the reason** rather than omitted or guessed.

## 6. Reproducibility

A result is reproducible only if all of the following are recorded with it:

1. **Exact command(s)** used to build and run the benchmark.
2. **Commit hash** of the ReduntDB tree and of any comparison harness.
3. **Configuration** files / flags (dataset seed, batch size, thread count, durability).
4. **Warmup** policy and iteration count.
5. **Repetitions** (sample count) and the **statistical treatment** (e.g. median of N runs,
   percentile estimation method).
6. The `environment.md` record for the host.

## 7. Tooling

- **Harness:** [Criterion.rs](https://github.com/bheisler/criterion.rs) for statistical
  benchmarking (warmup, sample sizes, outlier detection, and confidence intervals).
- **Comparison:** Criterion's baseline/comparison mode (`--save-baseline`,
  `--baseline <name>`) to detect regressions and to compare pre/post changes on the same host.
- **CPU pinning:** pin the benchmark process to a fixed set of cores (e.g. `taskset` /
  `core_affinity`) so scheduling noise does not contaminate results.
- **Machine isolation:** run benchmarks on an otherwise-idle host; stop background services
  and other load generators.
- **Warm vs cold cache:** record explicitly whether the run used a warm page cache (steady
  state) or a cold cache (post-restart / dropped caches); both may be reported but must be
  labeled, since they answer different questions.

## 8. Reporting discipline

- Every number in `results.md` traces back to a recorded command and an `environment.md`
  record.
- Negative or disappointing results are reported, not hidden (PLAN.md §19).
- Correctness is never sacrificed to improve a benchmark number (PLAN.md §14).
- Until runs exist, all result cells remain `pending` / `—`.

## References

- PLAN.md §12 (Performance Benchmarking), §12.1–§12.3, §14, §19.
- `docs/plans/architecture/reduntdb-overview.md` §4 (scope boundaries), §6.
- Criterion.rs — user guide and statistical methodology.
  https://bheisler.github.io/criterion.rs/book/
- Criterion.rs repository. https://github.com/bheisler/criterion.rs
- `docs/plans/experiments/*` (per-experiment designs referenced by the dimensions above).
