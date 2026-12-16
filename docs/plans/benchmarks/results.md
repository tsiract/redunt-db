# ReduntDB — Benchmark Results

> ## Measured results exist for Experiment 1 (record storage + codec), Experiment 2 (indexing),
> ## and Experiment 3 (transactions + WAL).
> Three runs are recorded: the **M1/M2 run** (`ENV-ID env-phase0-2026-12-16-a`, Criterion mean
> estimates) in §3.1/§5.1; the **Phase 0.2 run** (`ENV-ID env-phase0-2026-12-17-a`) — a
> dedicated **p50/p95/p99/max percentile** pass with the redb/Fjall/SQLite/in-memory
> comparators — in §3.2, §4, and §5; and the **M3 run** (`ENV-ID env-phase0-2026-12-17-b`) — the
> single-node transaction engine (WAL + MVCC + OCC) percentile pass — in §6. All environment
> records are in `environment.md`. Experiment rows for Exp4–Exp7 and the resource measurements
> remain `pending` (not run) and are left as templates; nothing in this file is estimated or
> borrowed from another system.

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

Two runs feed this section. The **M1/M2 run** (`env-phase0-2026-12-16-a`) measured the
in-memory and redb substrates on a **1,000-record** dataset and is reported as Criterion's
**mean** with a 95% confidence interval (Criterion 0.5.1 emits no percentiles). The **Phase 0.2
run** (`env-phase0-2026-12-17-a`) re-measured at the **10,000-record `S` tier** with a
dedicated percentile pass; because it adds the Fjall and SQLite comparators it is presented in
full in **§4**.

### 3.1 Measured — M1/M2 run (`env-phase0-2026-12-16-a`)

Dataset 1,000 records. Values are Criterion **mean estimates** `[lower, upper]`, not
percentiles; "n gets" rows time the whole batch.

| Experiment | Workload | Dataset | Engine/Config | mean [lower, upper] | Throughput | Notes |
|------------|----------|---------|---------------|---------------------|------------|-------|
| Exp1 | batch insert | 1k | in-memory / release | 906.80 µs [829.98, 996.19] | 1.10 Melem/s | non-durable lower bound |
| Exp1 | batch insert | 1k | redb / release | 15.807 ms [15.778, 15.848] | 63.3 Kelem/s | one durable batch |
| Exp1 | read by ID | 1k | in-memory / release | 581.86 µs [516.11, 659.90] | 1.72 Melem/s | 1,000 point gets |
| Exp1 | read by ID | 1k | redb / release | 1.6524 ms [1.4311, 1.9113] | 605 Kelem/s | redb file = 1,589,248 bytes for 1,000 records |

Single-record insert / point get / range scan / recovery / update / delete at the **S tier**
(10k) are measured for all four engines in §4; the larger tiers (100k / 1M) and the 10M tier
were **not** run here — 10M is out of scope on this guest (see §4 caveats). No value is
extrapolated from the 1k results.

### 3.2 Record codec (`record_codec`) — including the decode-outlier investigation

The codec bench decodes/encodes a 1,000-record batch whose **mean encoded size is 90 bytes**.
Two passes: Criterion (mean) and a deterministic percentile pass over **n = 200,000** raw
per-record latency samples (nearest-rank; each sample also pays one `Instant::now()`/`elapsed()`
pair — negligible for decode, a few ns for encode).

| Pass | Workload | Dataset | Engine/Config | p50 | p95 | p99 | max | mean | Notes |
|------|----------|---------|---------------|-----|-----|-----|-----|------|-------|
| Percentile (`env-17-a`) | encode | 1k (90 B/rec) | release | 86.0 ns | 110.0 ns | 135.0 ns | 36,860 ns | 93.1 ns | per record |
| Percentile (`env-17-a`) | decode | 1k (90 B/rec) | release | 256.0 ns | 305.0 ns | 361.0 ns | 195,115 ns | 278.9 ns | per record |
| Criterion (`env-17-a`) | encode | 1k | release | — | — | — | — | 67.885 µs [64.194, 71.856] | 14.73 Melem/s |
| Criterion (`env-17-a`) | decode | 1k | release | — | — | — | — | 256.76 µs [246.75, 267.95] | 3.89 Melem/s |
| Criterion (`env-16-a`) | encode | 1k | release | — | — | — | — | 71.159 µs [67.104, 75.369] | 14.05 Melem/s; 24% outliers |
| Criterion (`env-16-a`) | decode | 1k | release | — | — | — | — | 263.60 µs [252.47, 275.53] | 3.79 Melem/s; 21% outliers |

**Decode-outlier finding (investigated).** Decode is **~3× encode** per record at the median
(256 ns vs 86 ns) — the expected structural cost (CRC32 verification, bounds checks, `Value`
construction vs a simple forward write). The **tail** is the reported artifact: decode `max`
(195 µs) is ≈540× its p99, and encode `max` (36.9 µs) is ≈273× its p99 — **isolated spikes**,
not a per-record constant cost. The same "high-severe" signature (19–24 % of Criterion samples)
appears on encode, decode, *and* **all three** `index_lookup` benches, in **both** runs — so it
is a property of the shared, un-pinnable 2-vCPU guest (scheduler preemption / noisy neighbours),
**not** a decode-specific defect. It is recorded here rather than silently dropped; absolute
tail values from this host are indicative only (see `environment.md` §6).

## 4. Comparison engines (Experiment 1 — fair comparison, Phase 0.2 percentile pass)

`env-phase0-2026-12-17-a`; dataset **S tier = 10,000 records**; seed `0x1234`; scan width = the
full index in one forward pass (repeated 5×). Every engine received the **same key and value
bytes** (`record_version_key` + `Record::encode` v1) and, where durable, **one commit per
logical write**: redb `fsync` per commit; Fjall `fdatasync` per commit (`SyncAll`); SQLite
`journal_mode=DELETE`, `synchronous=FULL`. **in-memory is not durability-equivalent** (no
fsync) and is shown only as an in-process lower bound. `setup`/`teardown` columns isolate
open/seed and close cost from the measured loop. Latency is per operation (per record for
`insert_single`/`update`/`delete`, per scan for `range_scan`, per reopen for `recovery`);
throughput is ops/s (rows/s for scans).

| Engine | Durability | Workload | setup µs | p50 µs | p95 µs | p99 µs | max µs | ops/s | teardown µs |
|--------|-----------|----------|---------:|-------:|-------:|-------:|-------:|------:|------------:|
| in-memory | none (lower bound) | insert_single | 0.1 | 0.2 | 0.3 | 0.4 | 12.1 | 4,204,942 | 345.8 |
| in-memory | none (lower bound) | point_get | 0.0 | 0.2 | 0.3 | 0.3 | 9.6 | 4,612,657 | 0.0 |
| in-memory | none (lower bound) | range_scan | 0.0 | 525.6 | 818.4 | 818.4 | 818.4 | 19,025,549 | 0.0 |
| in-memory | none (lower bound) | batch_insert | 0.1 | — | — | — | — | 4,952,898 | 0.0 |
| in-memory | none (lower bound) | update | 0.1 | 0.2 | 0.3 | 0.3 | 10.2 | 4,275,317 | 0.0 |
| in-memory | none (lower bound) | delete | 0.1 | 0.2 | 0.3 | 0.4 | 9.8 | 4,460,045 | 0.2 |
| **redb** | fsync per commit | insert_single | 4791.9 | 3077.3 | 3523.2 | 4432.0 | 8172.3 | 357 | 4727.8 |
| redb | fsync per commit | point_get | 0.0 | 1.0 | 1.2 | 1.5 | 10.9 | 1,009,009 | 0.0 |
| redb | fsync per commit | range_scan | 0.0 | 1411.7 | 1476.2 | 1476.2 | 1476.2 | 7,083,879 | 0.0 |
| redb | fsync per commit | recovery | 0.0 | 1153.1 | 1153.1 | 1153.1 | 1153.1 | 867 | 3537.5 |
| redb | fsync per commit | batch_insert | 3799.6 | — | — | — | — | 473,458 | 0.0 |
| redb | fsync per commit | update | 3799.6 | 2647.8 | 2662.9 | 2942.0 | 28831.6 | 380 | 0.0 |
| redb | fsync per commit | delete | 3799.6 | 3087.7 | 3097.8 | 3249.5 | 10367.8 | 342 | 8079.4 |
| Fjall | fdatasync per commit (SyncAll) | insert_single | 11960.4 | 2206.7 | 2217.8 | 2459.0 | 16335.6 | 453 | 161911.1 |
| Fjall | fdatasync per commit (SyncAll) | point_get | 0.0 | 0.5 | 0.9 | 1.4 | 13.3 | 1,709,545 | 0.0 |
| Fjall | fdatasync per commit (SyncAll) | range_scan | 0.0 | 2329.1 | 2780.2 | 2780.2 | 2780.2 | 4,293,513 | 0.0 |
| Fjall | fdatasync per commit (SyncAll) | recovery | 0.0 | 13570.8 | 13570.8 | 13570.8 | 13570.8 | 74 | 1148.3 |
| Fjall | fdatasync per commit (SyncAll) | batch_insert | 4645.6 | — | — | — | — | 1,118,936 | 0.0 |
| Fjall | fdatasync per commit (SyncAll) | update | 4645.6 | 2206.4 | 2216.2 | 2421.4 | 5206.7 | 461 | 0.0 |
| Fjall | fdatasync per commit (SyncAll) | delete | 4645.6 | 2206.7 | 2217.1 | 2443.5 | 14886.6 | 453 | 214087.5 |
| SQLite | fsync per commit (synchronous=FULL) | insert_single | 2303.0 | 4413.9 | 5756.0 | 7527.0 | 17240.4 | 212 | 89.7 |
| SQLite | fsync per commit (synchronous=FULL) | point_get | 0.0 | 5.2 | 5.5 | 7.7 | 39.8 | 189,470 | 0.0 |
| SQLite | fsync per commit (synchronous=FULL) | range_scan | 0.0 | 1776.5 | 2021.9 | 2021.9 | 2021.9 | 5,628,935 | 0.0 |
| SQLite | fsync per commit (synchronous=FULL) | recovery | 0.0 | 176.1 | 176.1 | 176.1 | 176.1 | 5,679 | 15.2 |
| SQLite | fsync per commit (synchronous=FULL) | batch_insert | 2047.4 | — | — | — | — | 648,174 | 0.0 |
| SQLite | fsync per commit (synchronous=FULL) | update | 2047.4 | 4413.1 | 5290.6 | 5729.8 | 13035.2 | 224 | 0.0 |
| SQLite | fsync per commit (synchronous=FULL) | delete | 2047.4 | 4413.5 | 4863.2 | 6192.8 | 9752.0 | 222 | 111.7 |

**Fairness caveats (must travel with this table).**

- **Durability is matched per *kind*, not per *implementation*:** "one durable commit per
  write" is the shared rule, but the underlying sync call differs by library (redb `fsync` vs
  Fjall `fdatasync`), and this guest's sync latency dominates the durable single-insert rows.
  Rows are comparable at the level of "one sync per write", not as a claim that the engines are
  byte-for-byte equivalently configured.
- `batch_insert` and `recovery` are **single-sample** (one atomic batch of 10,000 / one reopen),
  so their p50/p95/p99 are n/a — only one measurement exists.
- in-memory is **not** durable and is a **lower bound**, never a comparison "win".
- All runs are single-threaded, warm-cache, on a **shared, un-pinnable 2-vCPU guest**; absolute
  values are indicative and best used for **relative** comparison within this run
  (`environment.md` §6).
- **RocksDB was not run** — it is **out of scope on this host** (C++ build + ~2.1 GiB free disk;
  see §11 and `environment.md` §3). No RocksDB row is fabricated.
- Raw output: `docs/plans/benchmarks/raw/storage-compare-phase0-2026-12-17.txt`.

## 5. Indexing (Experiment 2)

Two benches cover this: `index_lookup` (read paths — point lookup and a 100-wide ordered range
over 10,000-entry indexes) and `index_write` (write/maintenance cost of maintaining index
entries, measured against an **in-memory** substrate so the numbers isolate index CPU cost, not
fsync). Read paths were measured in both runs; write overhead only in the Phase 0.2 run.

### 5.1 Read paths (10,000 entries per index)

| Experiment | Workload | Dataset | Engine/Config | mean [lower, upper] | Throughput | Notes |
|------------|----------|---------|---------------|---------------------|------------|-------|
| Exp2 | ordered point lookup | 10k | B-tree index (`env-17-a`) | 265.96 ns [245.24, 288.42] | 3.76 Melem/s | 21% high-severe outliers |
| Exp2 | hash point lookup | 10k | hash index (`env-17-a`) | 304.56 ns [280.19, 331.38] | 3.28 Melem/s | |
| Exp2 | ordered range (100) | 10k | B-tree index (`env-17-a`) | 9.3626 µs [8.7187, 10.071] | 106.8 Kelem/s | per 100-wide range scan |
| Exp2 | ordered point lookup | 10k | B-tree index (`env-16-a`) | 257.00 ns [240.70, 275.32] | 3.89 Melem/s | M1/M2 run; 19% outliers |
| Exp2 | hash point lookup | 10k | hash index (`env-16-a`) | 298.84 ns [274.50, 325.45] | 3.35 Melem/s | M1/M2 run; 23% outliers |
| Exp2 | ordered range (100) | 10k | B-tree index (`env-16-a`) | 8.9714 µs [8.3494, 9.6549] | 111.5 Kelem/s | M1/M2 run; 21% outliers |

### 5.2 Index write / maintenance overhead (`index_write`, in-memory substrate, 10,000 entries)

| Experiment | Workload | Dataset | Engine/Config | mean [lower, upper] | Throughput | Notes |
|------------|----------|---------|---------------|---------------------|------------|-------|
| Exp2 | ordered put + commit | 10k | one B-tree index | 1.8481 ms [1.7464, 1.9590] | 5.41 Melem/s | 23% high-severe outliers |
| Exp2 | hash put + commit | 10k | one hash index | 2.8226 ms [2.7056, 2.9465] | 3.54 Melem/s | 23% high-severe outliers |
| Exp2 | ordered delete + commit | 10k | one B-tree index | 1.0348 ms [968.47 µs, 1.1065 ms] | 9.66 Melem/s | 10k deletes |
| Exp2 | 4 ordered put + commit | 10k | four B-tree indexes | 8.2770 ms [7.9372, 8.6358] | 4.83 Melem/s | ≈4.5× the 1-index cost |

Maintaining **four** B-tree indexes costs ≈4.5× maintaining one (1.85 ms → 8.28 ms for the same
10,000 puts), i.e. index write cost scales **near-linearly** in the number of indexes — the
expected result and the first measured evidence for the "index write overhead" question
(`conclusions.md` §2 Q4). Composite-filter and indexed-vs-unindexed rows at the 1M tier remain
`pending`.

## 6. Transactions and WAL (Experiment 3)

**Measured** — `ENV-ID env-phase0-2026-12-17-b`; the M3 single-node transaction engine
(`redunt-tx`: WAL + MVCC record versions + optimistic concurrency control). Bench:
`crates/redunt-bench/benches/transactions.rs`, a dedicated percentile pass (nearest-rank over
raw per-operation samples) mirroring the `storage_compare` conventions. Raw output:
`docs/plans/benchmarks/raw/transactions-m3-2026-12-17.txt`; command:
`cargo bench -p redunt-bench --bench transactions`.

Durability ordering actually implemented and exercised here: append the transaction's
`Begin`/`Put`/`Delete` frames → append the `Commit` marker → **`fsync` the WAL** → apply the
batch to the storage engine → publish the new `visible_ts` → return success. A commit is
acknowledged **only after** its WAL durability barrier completes. The in-memory engine still
pays the WAL `fsync` (the WAL is the durability substrate); it is shown as a lower bound for
the engine-side cost, **not** as a durable engine.

| Experiment | Workload | n | Engine/Config | p50 µs | p90 µs | p95 µs | p99 µs | Throughput | Notes |
|------------|----------|--:|---------------|-------:|-------:|-------:|-------:|-----------:|-------|
| Exp3 | begin + commit (empty, read-only tx) | 200,000 | memory, no WAL write | 0.05 | 0.06 | 0.06 | 0.06 | 18,513,352 tx/s | no frame, no `fsync`; pure MVCC/tx bookkeeping |
| Exp3 | single-record tx | 100 | memory, WAL `fsync`/tx | 627.53 | 715.86 | 758.14 | 819.70 | 1,552 tx/s | one commit frame + one WAL `fsync` per tx |
| Exp3 | single-record tx | 100 | redb, WAL `fsync` + redb commit | 923.22 | 1139.13 | 1344.96 | 1405.81 | 1,034 tx/s | **two** durability barriers per tx (WAL `fsync` + redb commit) |
| Exp3 | multi-record tx (10 inserts) | 100 | memory, WAL `fsync`/tx | 662.30 | 732.45 | 782.48 | 803.71 | 1,475 tx/s | one WAL sync amortised over 10 records |
| Exp3 | batch commit (10,000 rows, one tx) | 10,000 | memory, one WAL `fsync` | — | — | — | — | 352,791 rows/s | a single durability barrier for the whole batch |
| Exp3 | snapshot read (MVCC chain scan) | 50,000 | memory | 0.41 | 0.45 | 0.47 | 0.54 | 2,368,808 reads/s | one bounded range scan per read (ADR-009 key order) |
| Exp3 | concurrent readers ×4 | 80,000 | memory | 0.80 | 0.86 | 0.88 | 0.94 | 696,979 reads/s | 4 threads × 20,000; **readers take no lock** |
| Exp3 | concurrent writers ×4 | 100 | memory | 632.94 | 928.16 | 1130.79 | 37011.82 | 565 tx/s | 4 threads × 25 disjoint commits; see serialization note below |
| Exp3 | mixed reads | 40,000 | memory | 0.79 | 0.84 | 0.86 | 0.91 | 1,257,654 reads/s | 2 readers × 20,000 while 2 writers commit |
| Exp3 | mixed writes | 50 | memory | 633.83 | 871.09 | 1439.55 | 18573.41 | 930 tx/s | 2 writers × 25 commits against concurrent readers |
| Exp3 | WAL append only (no sync) | 1,119,872 B | raw `Wal::append_frames` | — | — | — | — | 69,812,538 bytes/s | serialize + write path only, no `fsync` |
| Exp3 | WAL sync once | 1 | one `fsync` over 1,119,872 B | — | — | — | — | 378 syncs/s | one durability barrier ≈ 2.65 ms |
| Exp3 | WAL commit sync (per-tx append + `fsync`) | 10,000 | raw WAL | 2206.68 | 2211.77 | 2217.78 | 2642.87 | 457 commits/s | the durability overhead a single commit pays on this host |
| Exp3 | recovery (replay from WAL) | 1,000 | memory engine, WAL-only | — | — | — | — | 2,470,734 rec/s | 83,980-byte WAL; committed=1, discarded=0 |
| Exp3 | recovery (replay from WAL) | 5,000 | memory engine, WAL-only | — | — | — | — | 2,348,574 rec/s | 419,980-byte WAL; committed=1, discarded=0 |
| Exp3 | recovery (replay from WAL) | 20,000 | memory engine, WAL-only | — | — | — | — | 1,373,145 rec/s | 1,691,788-byte WAL; committed=1, discarded=0 |

**Process memory (RSS).** Benchmark process `VmRSS` at start = **1,300 KiB** → end =
**10,484 KiB** (delta ≈ 9.2 MiB) across the whole `transactions` bench. This does not include
the separate recovery child processes (which exit between measurements).

**Comparison against the Phase 0.2 baseline (`env-phase0-2026-12-17-a`).** The Phase 0.2 redb
`insert_single` row was **p50 3077.3 µs / 357 ops/s** (one durable commit per write). The M3
redb `single_record_tx` row is **p50 923.22 µs / 1,034 tx/s** — but the workloads are **not
directly comparable**: Phase 0.2 measured raw redb point-insert commits into the shared record
table, whereas M3 measures a full logical transaction (WAL frame + WAL `fsync` + apply to redb +
redb commit). The two figures are recorded side by side for transparency, not as a claimed
speed-up. The one cross-checkable constant is the **host `fsync` latency**: Phase 0.2 measured
Fjall `fdatasync` at ≈2,206 µs; M3 measures the raw WAL per-commit `fsync` at **p50 2,206.68 µs**
— two independent measurements agreeing, which corroborates that the durability barrier (not
the code) dominates every committed-write row on this guest.

**Caveats (must travel with this table).**

- **Single-node only.** These are one-process, single-node transactions; there is no
  distributed commit, no replication, and no cross-node coordination (all explicitly out of
  scope for M3).
- **Serialization points.** Commits serialize on one manager-level `commit_lock` critical
  section (assign commit-`ts` → append WAL → `fsync` → apply → publish). The
  `concurrent_writers ×4` p99 (37,011 µs) reflects queueing behind that section plus the
  shared `fsync`; readers are lock-free and scale independently (`concurrent_readers ×4`
  ≈697k reads/s vs ≈2.37M reads/s single-threaded — throughput drops because the guest has only
  2 logical cores, not because of a read lock). No global lock spans the whole database; the
  only cross-transaction lock is the commit critical section.
- **In-memory rows are lower bounds, not durability results.** They include the WAL `fsync`
  but not a durable engine commit; the redb rows pay both barriers.
- **Shared, un-pinnable 2-vCPU guest.** Absolute values are indicative and best compared
  **within** this run (`environment.md` §6). Tail outliers (e.g. writer p99) are the same
  scheduler-preemption artifact documented in §3.2.
- **Process-crash, not power-loss.** Recovery is demonstrated with real child-process
  termination (`SIGABRT`) in `crates/redunt-tx/tests/recovery.rs`; power-loss durability is
  **not** claimed (no battery-backed/`O_DIRECT` test environment here).
- **No garbage collection.** Version cleanup is **not** implemented (deliberate — snapshot
  safety must be demonstrated first); recovery replay rates therefore include every retained
  version.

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
| storage size | 1k | redb (`env-16-a`) | 1,589,248 bytes | measured file size for 1,000 records (M1/M2); the 1M tier is not measured |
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
4. Keep the `methodology.md` §5 fairness rules and the §4 caveats above visible for any
   comparison row.
5. Never back-fill cells from expectation or from another system's published numbers.

## References

- PLAN.md §11 (experiments), §12 (benchmarking), §12.1–§12.3, §14.
- `docs/plans/benchmarks/methodology.md` (dimensions, report format, fairness).
- `docs/plans/benchmarks/environment.md` (host record template).
- `docs/plans/experiments/*` (per-experiment designs).
