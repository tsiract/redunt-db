# ReduntDB — Benchmark Conclusions

> Status: Phase 0.2 — **first measured results recorded (Experiment 1 + Experiment 2, S tier
> only).** §4 now holds findings backed by `results.md` §3–§5 under `ENV-ID
> env-phase0-2026-12-17-a` (and the M1/M2 run `env-phase0-2026-12-16-a`). Findings are scoped
> to **one shared 2-vCPU guest at a single 10,000-record tier**; they are **facts about this
> run**, not general verdicts, and the §1 prohibitions below still bind any claim beyond them.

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
| Storage engine choice (redb vs RocksDB vs Fjall vs custom) | Exp1 + Exp3 across engines at matched durability (`results.md` §3–§4) | **partial — S tier measured** (`results.md` §4, `env-17-a`); 100k/1M/10M, concurrency, and Exp3 WAL still open; RocksDB not run |
| LSM-first vs B-tree-first | Exp1 write/read/scan matrix across dataset tiers | pending (one tier only) |
| UUIDv7 vs ObjectId-like IDs | Exp1 insert-throughput + index-size + cache-locality runs | pending |
| Index write overhead | Exp2 index-update-overhead (write + N indexes) | **partial — S tier measured** (`results.md` §5.2): near-linear in index count |
| Incremental vs recompute projections | Exp4 incremental vs full-recompute | pending |
| Keyset vs offset pagination | Exp5 first/next/random page, indexed vs unindexed | pending |
| Shard scaling | Exp6 throughput-vs-thread-count scaling runs | pending |
| Records moved on rebalance | Exp7 node add/remove under stable hashing vs modulo | pending |
| WAL throughput / durability cost | Exp3 WAL throughput under matched fsync policies | pending |
| Recovery time | Exp3 crash-recovery timing | **partial — reopen timing measured** (`results.md` §4); crash-recovery itself not run |
| Projection lag contract (ATOMIC/ASYNC/DEFERRED) | Exp4 lag measurement per sync mode | pending |

## 4. Findings (measured)

Each finding cites the `results.md` row and `ENV-ID`. "Confidence" is confidence that the
finding is a real property of **this host/run**, not a general cross-system ranking.

| # | Finding | Evidence | Confidence | Impacts |
|---|---------|----------|------------|---------|
| F1 | **Durable single-key writes are sync-bound.** At one sync per write, p50 latency is dominated by the sync call: Fjall ≈2.21 ms, redb ≈3.08 ms, SQLite ≈4.41 ms per record. This measures the *sync path plus commit bookkeeping*, not the read/seek data structure; the three engines do not issue the identical sync call (redb `fsync`, Fjall `fdatasync`). | `results.md` §4 (`insert_single`) | Medium (direction); Low as an engine ranking | ADR-001 |
| F2 | **Batching removes the per-op sync penalty.** One atomic durable batch of 10,000: in-memory ≈4.95 M ops/s, Fjall ≈1.12 M, SQLite ≈648 k, redb ≈473 k ops/s — orders of magnitude above per-record durable inserts for the same engines. | `results.md` §4 (`batch_insert`) | Medium (single sample each) | ADR-001, ADR-005 (WAL batching) |
| F3 | **Warm point reads are sub-µs to low-µs.** p50: in-memory 0.2 µs, Fjall 0.5 µs, redb 1.0 µs, SQLite 5.2 µs (SQLite pays the SQL/VM layer). All data is resident; this is a warm-cache comparison. | `results.md` §4 (`point_get`) | Medium-high (10k samples) | ADR-001 |
| F4 | **Reopen cost differs sharply.** Reopen + first read of 10,000 entries: SQLite ≈176 µs, redb ≈1,153 µs, Fjall ≈13,571 µs (≈12× redb). Fjall's larger reopen is a measured operational cost of its LSM segment metadata. | `results.md` §4 (`recovery`) | Medium (single sample each) | ADR-001 |
| F5 | **Range scans favour the in-memory/B-tree paths here.** Full forward scan of 10,000 entries: in-memory ≈19.0 M rows/s, redb ≈7.08 M, SQLite ≈5.63 M, Fjall ≈4.29 M. | `results.md` §4 (`range_scan`) | Medium | ADR-001, ADR-004 |
| F6 | **Index write cost scales near-linearly in the number of indexes:** maintaining four B-tree indexes costs ≈4.5× maintaining one for the same 10,000 puts (1.85 ms → 8.28 ms); no super-linear blow-up observed at this size. | `results.md` §5.2 | Medium-high | ADR-004 |
| F7 | **Codec: decode ≈3× encode** per record at p50 (256 ns vs 86 ns; 90 B/record). Criterion's "high-severe" outliers (19–24 % of samples) appear on encode, decode, **and** every index bench → a host-scheduling artifact, not a codec defect. | `results.md` §3.2 | High (n = 200,000) | ADR-003 |

## 4b. Limitations (must be read with every finding above)

- **One host, one tier, one seed.** Only the shared, un-pinnable 2-vCPU guest
  (`env-phase0-2026-12-17-a`) and the `S` = 10,000-record tier were measured (plus the M1/M2
  1,000-record runs). No 100k/1M/10M tiers, no concurrency, no cold-cache runs.
- **Durability matched only per *kind*:** "one sync per write" is shared, but the sync call
  differs (redb `fsync` vs Fjall `fdatasync`); rows are not byte-for-byte equivalent configs.
- **`batch_insert` and `recovery` are single-sample** — no percentiles, no error bars.
- **RocksDB was not run** (C++ build + ~2.1 GiB free disk). No result is inferred for it.
- **Absolute values are host-specific**; use them for **relative** comparison within this run
  only (`environment.md` §5). The sandbox has since been rescheduled onto a different guest of
  the same family, which is exactly why a new `ENV-ID` was assigned.
- **Unresolved questions:** (i) does F1/F2 hold at 1M/10M scale and with a real WAL (Exp3)? (ii)
  is Fjall's reopen cost (F4) amortizable or structural? (iii) does the near-linear index-write
  scaling (F6) hold for composite/covering indexes? (iv) does point-read ranking (F3) survive a
  dataset that exceeds RAM?

Guidelines for populating §4:

- Record **facts** (what was measured) separately from **recommendations** (what to do),
  per PLAN.md §13.
- Report negative findings; a failed experiment that prevents an expensive mistake is a valid
  result (PLAN.md §19).
- Do not upgrade a provisional decision to final on the strength of a single unreplicated run.
- Any conclusion that depends on extrapolation beyond the measured dataset size must be
  labeled as an unverified projection (PLAN.md §12.2).

## 5. Current state of conclusions

- **Partial conclusions are now supported by measurement** at the S tier (F1–F7, §4). Nothing
  beyond that scope is concluded, and no ADR recommendation is upgraded on the strength of the
  single unreplicated run.
- **ADR-001 (redb substrate) is not changed:** the S-tier results neither contradict nor
  newly justify redb's selection. redb's durability and range-scan behaviour are competitive;
  Fjall's reopen latency (F4) is a point in redb's favour on this host, but the dataset is
  small and single-sample. The recommendation stays **Provisional**, and this iteration records
  the evidence rather than acting on it.
- **ADR-009 (version-key encoding)** was added this iteration on the strength of an
  *encoding-correctness* property test (not a benchmark) — see that ADR.
- The questions and gating table remain stable; anything still `pending` will be answered only
  by real runs at the remaining tiers and, for transactions, by Experiment 3.

## References

- PLAN.md §4.1 (IDs), §5.4 (projection maintenance), §5.3 (query-backed fields), §7.3 (index
  maintenance), §8.2/§8.6 (partitioning/rebalancing), §9 (storage engines), §10.1
  (shard-per-core), §12 (benchmarking), §13 (decision questions), §14, §19.
- `docs/plans/benchmarks/methodology.md` (dimensions, datasets, fairness).
- `docs/plans/benchmarks/environment.md` (host record).
- `docs/plans/benchmarks/results.md` (measured results — §3–§5).
- `docs/plans/architecture/reduntdb-overview.md` §3 (ADR index).
