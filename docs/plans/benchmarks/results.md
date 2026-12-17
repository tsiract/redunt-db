# ReduntDB — Benchmark Results

> ## Measured results now exist for Experiment 1 (record storage + codec, incl. the REC-6 JSON
> ## reference), Experiment 2 (indexing), Experiment 3 (transactions + WAL), and Experiments
> ## 4–7 (projections, query-backed fields, concurrency, partitioning) at the reduced tier.
> Four runs are recorded: the **M1/M2 run** (`ENV-ID env-phase0-2026-12-16-a`, Criterion mean
> estimates) in §3.1/§5.1; the **Phase 0.2 run** (`ENV-ID env-phase0-2026-12-17-a`) — a
> dedicated **p50/p95/p99/max percentile** pass with the redb/Fjall/SQLite/in-memory
> comparators — in §3.2, §4, and §5; the **M3 run** (`ENV-ID env-phase0-2026-12-17-b`) — the
> single-node transaction engine (WAL + MVCC + OCC) percentile pass — in §6; and the **P1.3 run**
> (`ENV-ID env-phase1-2026-12-17-a`) — the Phase 1 benchmark-validation pass over projections,
> query-backed fields, concurrency, partitioning, and the record-format reference — in §3.3 and
> §7–§11. All environment records are in `environment.md`.
>
> **Scope of the P1.3 rows.** Every Exp4–Exp7 / REC-4 / REC-6 row below is the **reduced tier**
> (small, CI-sized datasets), the only tier this shared 2-vCPU / 3.8 GiB guest can hold; the
> larger 100k/1M/10M template rows are marked **N/A (not run)** with the reason, never estimated.
> Nothing in this file is estimated or borrowed from another system.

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
tail values from this host are indicative only (see `environment.md` §7).

### 3.3 Record-format reference (REC-6) — JSON text vs format v1

**Measured** — `ENV-ID env-phase1-2026-12-17-a`; bench `crates/redunt-bench/benches/record_format.rs`,
reduced tier; raw output `docs/plans/benchmarks/raw/record-format-p1.3-2026-12-17.txt`. REC-6 asks
for one **established** format as a design reference for ADR-003. This harness serialises the
same records to **JSON text** with `serde_json` (`engine = json`). The mapping
(`record_format.rs::value_to_json`) is explicit and lossless — `Decimal`/`Bytes`/`Timestamp` are
tagged — so no field is silently dropped or narrowed. JSON stays a bounded *field* type in
ReduntDB; it is a **reference point**, not a candidate container (ADR-003).

| Encoding | Workload | Dataset | n | p50 | p95 | p99 | Throughput | Notes |
|----------|----------|---------|--:|----:|----:|----:|-----------:|-------|
| format v1 (binary) | worked example size | ADR-003 §9.2 | 78 B | — | — | — | — | asserted 78 bytes at runtime |
| JSON text | worked example size | ADR-003 §9.2 | 172 B | — | — | — | — | **2.2×** the binary format |
| format v1 (binary) | encode | worked example | 200,000 | 0.10 µs | 0.12 µs | 0.16 µs | 9,565,551 enc/s | per record |
| format v1 (binary) | decode (+CRC32) | worked example | 200,000 | 0.27 µs | 0.30 µs | 0.33 µs | 3,637,804 dec/s | per record |
| format v1 (binary) | encode | 1,000 synthetic | 1,000 | 0.09 µs | 0.10 µs | 0.12 µs | 11,361,183 enc/s | avg 90.3 B/record |
| format v1 (binary) | decode (+CRC32) | 1,000 synthetic | 1,000 | 0.25 µs | 0.26 µs | 0.30 µs | 3,957,481 dec/s | avg 90.3 B/record |
| JSON text | size | 1,000 synthetic | 212,178 B | — | — | — | — | avg 212.2 B/record — **2.35×** the binary format |
| JSON text | encode (serialize) | 1,000 synthetic | 1,000 | 1.42 µs | 1.62 µs | 1.84 µs | 691,552 enc/s | `serde_json::to_string` |
| JSON text | decode (parse) | 1,000 synthetic | 1,000 | 0.78 µs | 0.82 µs | 0.87 µs | 1,269,134 dec/s | parse into `serde_json::Value` — parse cost only, **not** a full record rebuild (a lower bound) |

**Derived ratios (division of the measured rows above, not separate measurements).**

- **Size:** the binary format is **2.2× smaller** on the worked example (78 B vs 172 B) and
  **2.35× smaller** on the 1,000-record synthetic mix (90.3 B vs 212.2 B) — per-record field
  **names** and textual numbers dominate JSON, exactly the ADR-003 §Advantages claim.
- **Encode:** JSON serialize is **≈16×** the binary encode at p50 (1.42 µs vs 0.09 µs).
- **Decode:** JSON parse is **≈3.1×** the binary decode at p50 (0.78 µs vs 0.25 µs), and the JSON
  figure is a **lower bound** (it stops at a parsed `Value`, without rebuilding a `Record`).

**Conclusion (recorded, not applied).** The measurements support retaining the **bespoke binary
layout** (`record_format.rs` §Decision): it is smaller and faster to encode/decode than JSON for
this typed workload, and JSON remains only the bounded `JSON(n)` field type. No layout change is
made on the strength of a single reduced-tier run. The evaluation and its decision support are
recorded in `ADR-003` §Research re-validation.

**Caveats.** Reduced tier (1,000 synthetic records; 200,000 encode/decode samples on the worked
example); `engine = json` is a text reference, not a competitor installation; absolute values are
host-specific and best compared **within** this run (`environment.md` §7).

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
  (`environment.md` §7).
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
  **within** this run (`environment.md` §7). Tail outliers (e.g. writer p99) are the same
  scheduler-preemption artifact documented in §3.2.
- **Process-crash, not power-loss.** Recovery is demonstrated with real child-process
  termination (`SIGABRT`) in `crates/redunt-tx/tests/recovery.rs`; power-loss durability is
  **not** claimed (no battery-backed/`O_DIRECT` test environment here).
- **No garbage collection.** Version cleanup is **not** implemented (deliberate — snapshot
  safety must be demonstrated first); recovery replay rates therefore include every retained
  version.

## 7. Projections (Experiment 4)

**Measured** — `ENV-ID env-phase1-2026-12-17-a`; bench
`crates/redunt-bench/benches/projections.rs`, **reduced tier**; raw output
`docs/plans/benchmarks/raw/projections-p1.3-2026-12-17.txt`. `engine = memory` isolates
ReduntDB's own projection-maintenance + change-feed cost and is **not** a durable engine. The
backfill row processes a 2-table equi-join published atomically at a pinned snapshot.

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp4 | initial backfill | 2,000 orders | equi-join projection (memory) | — | — | — | 309,096 rows/s | one full backfill at a pinned snapshot; generation published atomically |
| Exp4 | incremental update | 500 changes | one-to-one (memory) | 7.62 µs | 9.02 µs | 13.17 µs | 127,358 updates/s | per maintain pass: consume the committed-change feed and rewrite the one affected row |
| Exp4 | incremental vs recompute | 2,500 rows | recompute_full (memory) | — | — | — | 309,105 rows/s | full rebuild of the whole dataset — compare with the single-change incremental row (analysis below) |
| Exp4 | large fan-out backfill | 500 groups | aggregate COUNT/SUM/MIN/MAX (memory) | — | — | — | 33,084 rows/s | one group per user over ≈4.0 orders each |
| Exp4 | large fan-out incremental | 500 deltas | ordered aggregate deltas (memory) | 15.69 µs | 28.15 µs | 40.90 µs | 56,373 updates/s | one new order applied as ordered COUNT/SUM/MIN/MAX deltas |
| Exp4 | projection lag (read) | 100,000 reads | lag metadata (memory) | 1.35 µs | 1.40 µs | 1.73 µs | 730,965 calls/s | read lag state: last applied source commit, pending changes, failures, last sync |
| Exp4 | one-to-many / high-update source / multi dependent projections | — | — | — | — | — | — | **N/A (not run)** — the reduced harness does not separate these relationship shapes (see `experiments/projections.md`) |
| Exp4 | projection lag under SYNC ATOMIC / ASYNC / DEFERRED | — | — | — | — | — | — | **N/A (not run)** — the P1.1 lag *read* is measured (row above); a per-sync-mode lag *distribution* is not |
| Exp4 | 100k tier | — | — | — | — | — | — | **N/A (not run)** — not run on this guest; reduced tier only |

**Incremental vs recompute (derived from the two measured rates above, not a separate
measurement).** Applying a **single** source change costs p50 **7.62 µs** (the incremental row),
whereas one full recompute of the 2,500-row dataset costs ≈**8.1 ms** at the measured
**309,105 rows/s** — i.e. incremental does **≈10³× less work for a single change**. For a batch of
**500** changes the two are closer: incremental ≈500 × 7.62 µs ≈ **3.8 ms** vs one recompute
≈**8.1 ms** (≈**2.1×**). Both are ratios of measured rates, not new measurements, and hold only
at this reduced tier/host.

## 8. Query-backed fields (Experiment 5)

**Measured** — `ENV-ID env-phase1-2026-12-17-a`; bench
`crates/redunt-bench/benches/query_mimic.rs`, **reduced tier**; raw output
`docs/plans/benchmarks/raw/query-mimic-p1.3-2026-12-17.txt`. Dataset: **200 parents × 40
interleaved children = 8,000 children** (`engine = memory`; setup load = 866,956 rows/s). Each
page is 10 rows.

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp5 | first page (10) | 8,000 children | indexed keyset (memory) | 8.36 µs | 10.52 µs | 16.23 µs | 113,264 pages/s | resolve the first page through the QUERY MIMIC field (ordered-equality seek) |
| Exp5 | next page (10) | 8,000 children | indexed keyset (memory) | 13.59 µs | 23.09 µs | 24.47 µs | 63,697 pages/s | the page after a returned keyset cursor (the cursor pins the snapshot) |
| Exp5 | random page (10) | 8,000 children | indexed keyset (memory) | 16.91 µs | 21.39 µs | 28.48 µs | 58,060 pages/s | page at a random depth (walked untimed over a 4-page fan-out, then timed) |
| Exp5 | indexed vs unindexed | 8,000 children | OrderedEquality vs full scan | 10.18 vs 789.72 µs | 11.66 vs 820.73 µs | 20.20 vs 835.55 µs | 96,110 vs 1,312 pages/s | declaring the parent-column index is **61×** faster at p50; without it the planner full-scans + residual-filters (documented degradation) |
| Exp5 | 1M children | — | — | — | — | — | — | **N/A (not run)** — the 1M tier does not fit this guest (see §12.2); reduced tier only |

## 9. Concurrency (Experiment 6)

**Measured** — `ENV-ID env-phase1-2026-12-17-a`; bench `crates/redunt-bench/benches/scaling.rs`,
**reduced tier**; raw output `docs/plans/benchmarks/raw/scaling-p1.3-2026-12-17.txt`. Dataset:
5,000 records seeded in one committed tx (298,988 rows/s); `engine = memory` (WAL `fsync` per
commit, **not** a durable engine). Each reader thread performs 20,000 snapshot reads; each writer
thread 25 disjoint single-record commits.

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp6 | multi-reader | 5,000 records | T=1 | 0.47 µs | 0.57 µs | 0.70 µs | 2,020,199 reads/s | 1 reader × 20,000; readers take no lock |
| Exp6 | multi-reader | 5,000 records | T=2 | 0.83 µs | 0.92 µs | 0.97 µs | 1,141,812 reads/s | 2 readers × 20,000 |
| Exp6 | multi-reader | 5,000 records | T=4 | 0.84 µs | 0.92 µs | 0.97 µs | 685,194 reads/s | 4 readers (guest: 2 logical cores) |
| Exp6 | multi-reader | 5,000 records | T=8 | 0.84 µs | 0.92 µs | 1.00 µs | 295,047 reads/s | 8 readers (guest: 2 logical cores) |
| Exp6 | multi-writer | 5,000 records | T=1 | 661.60 µs | 1104.17 µs | 1237.96 µs | 1,426 tx/s | 1 writer × 25 disjoint commits; WAL `fsync` each |
| Exp6 | multi-writer | 5,000 records | T=2 | 608.34 µs | 762.59 µs | 16179.55 µs | 1,067 tx/s | 2 writers × 25 commits |
| Exp6 | multi-writer | 5,000 records | T=4 | 625.70 µs | 1196.82 µs | 32160.37 µs | 511 tx/s | 4 writers × 25 commits |
| Exp6 | multi-writer | 5,000 records | T=8 | 629.58 µs | 21167.06 µs | 68387.12 µs | 293 tx/s | 8 writers × 25 commits |
| Exp6 | read/write — reads | 5,000 records | 1 reader : 1 writer | 0.84 µs | 0.98 µs | 1.28 µs | 1,040,294 reads/s | reads while 1 writer commits concurrently |
| Exp6 | read/write — writes | 5,000 records | 1 reader : 1 writer | 593.30 µs | 648.30 µs | 681.57 µs | 1,669 tx/s | commits while 1 reader reads |
| Exp6 | read/write — reads | 5,000 records | 2 readers : 2 writers | 0.86 µs | 1.00 µs | 1.65 µs | 745,255 reads/s | |
| Exp6 | read/write — writes | 5,000 records | 2 readers : 2 writers | 647.66 µs | 1804.47 µs | 12456.51 µs | 921 tx/s | |
| Exp6 | read/write — reads | 5,000 records | 4 readers : 4 writers | 0.83 µs | 0.97 µs | 1.15 µs | 270,227 reads/s | |
| Exp6 | read/write — writes | 5,000 records | 4 readers : 4 writers | 625.16 µs | 7008.11 µs | 27331.11 µs | 523 tx/s | |
| Exp6 | shard-per-core scaling | — | — | — | — | — | — | **N/A (not run)** — the shard-per-core runtime shape is P1.5; this bench measures the single-node transaction engine's thread scaling |
| Exp6 | 1M tier | — | — | — | — | — | — | **N/A (not run)** — reduced tier only |

**Scaling observation (this host).** Both read and write throughput are **highest at T=1** and
**fall** as threads increase (reads 2.02 M → 0.30 M/s; writes 1,426 → 293 tx/s from T=1→T=8).
This is a property of the **2-logical-core guest**, not a scaling law: beyond 2 threads the run
oversubscribes the CPU, and writer p50 stays ≈0.6 ms while the **tail** (p99) climbs (queueing
behind the single commit critical section + the shared WAL `fsync`). The single-node transaction
engine has **no read lock** (readers scale independently at T≤2), and the only cross-transaction
lock is the commit critical section.

## 10. Partitioning (Experiment 7) and REC-4

**Measured** — `ENV-ID env-phase1-2026-12-17-a`; bench `crates/redunt-bench/benches/partitioning.rs`,
**reduced tier**; raw output `docs/plans/benchmarks/raw/partitioning-p1.3-2026-12-17.txt`. The
simulator does no IO; movement is quantised to whole virtual partitions (the migration unit).
Reduced tier: **4,096 VPs, 8 nodes, 100,000 keys**.

| Experiment | Workload | Dataset | Engine/Config | p50 | p95 | p99 | Throughput | Notes |
|------------|----------|---------|---------------|-----|-----|-----|------------|-------|
| Exp7 | records moved on node add | 4,096 VPs, 8→9 nodes | rendezvous (HRW) | — | — | — | — | **462 / 4,096 VPs move (0.1128)** ≈ 1/(N+1) — the rendezvous floor |
| Exp7 | records moved on node remove | 4,096 VPs, 9→8 nodes | rendezvous (HRW) | — | — | — | — | **462 / 4,096 (0.1128)**; only the departing node's ≈1/N must move |
| Exp7 | vs hash % node_count | 4,096 VPs, 8→9 nodes | naive modulo | — | — | — | — | **3,643 / 4,096 (0.8894)** remap — the near-total churn rendezvous avoids (modulo disallowed, ADR-007 §4) |
| Exp7 | hashing spread | 100,000 keys, 4,096 VPs | FNV-1a + mix | 0.04 µs | 0.04 µs | 0.05 µs | 23,549,664 keys/s | max **49** vs mean **24.4** per VP (**2.01×** imbalance) |
| REC-4 | UUIDv7 routing spread | 100,000 ids, 4,096 VPs | FNV-1a + mix | 0.06 µs | 0.06 µs | 0.06 µs | 17,471,311 keys/s | max **42** vs mean **24.4** (**1.72×**); UUIDv7 ids route across all 4,096 VPs — no left-most routing hotspot |
| REC-4 | UUIDv7 vs 12-byte ObjectId storage / insert hotspot | — | — | — | — | — | — | **N/A (not run)** — the *routing spread* is measured (row above); the **physical** insert-locality hotspot and the 12-byte-id storage comparison are not (ADR-002 revisit trigger stays open) |
| Exp7 | 65,536-VP / 32-node tier | — | — | — | — | — | — | **N/A (not run)** — heavy tier only |

**Partition-count / hashing-spread reading.** Rendezvous HRW moves **≈1/(N+1)** of the space
(11.3 % on 9 nodes), whereas `hash % node_count` moves **≈89 %** — the exact churn the design
avoids; the router stays `hash % node_count`-free. Both key families route near-uniformly across
the 4,096 VPs (max/mean 1.72–2.01×, i.e. within expected hashing noise at this key count); UUIDv7
shows **no** left-most routing hotspot. The VP-count choice (REC-3) is therefore not decided by
this run — 4,096 is measured only as the reduced-tier size.

## 11. Resource / overhead measurements

Rows below are **measured** at the reduced tier (`env-phase1-2026-12-17-a`) except where a
different run is named. RSS is the benchmark process's `VmRSS` delta (`/proc/self/status`).

| Metric | Dataset | Engine/Config | Value | Notes |
|--------|---------|---------------|-------|-------|
| index size | 1M | — | **N/A (not run)** | the 1M tier is not measured on this guest |
| storage size | 1k | redb (`env-16-a`) | 1,589,248 bytes | measured file size for 1,000 records (M1/M2) |
| storage size | 1M | redb | **N/A (not run)** | not measured |
| memory consumption (RSS) | reduced | `record_format` bench | 2,620 KiB delta | 1,172 → 3,792 KiB (`env-phase1-2026-12-17-a`) |
| memory consumption (RSS) | reduced | `projections` bench | 7,080 KiB delta | 1,176 → 8,256 KiB |
| memory consumption (RSS) | reduced | `query_mimic` bench | 3,728 KiB delta | 1,176 → 4,904 KiB |
| memory consumption (RSS) | reduced | `scaling` bench | 6,128 KiB delta | 1,172 → 7,300 KiB |
| memory consumption (RSS) | reduced | `partitioning` bench | 10,656 KiB delta | 1,280 → 11,936 KiB |
| memory consumption (RSS) | 1k tx | `transactions` bench (`env-17-b`) | 9,184 KiB delta | 1,300 → 10,484 KiB (whole bench) |
| CPU utilization | 1M | — | **N/A (not run)** | no per-shard CPU sampler |
| allocation count | 1M | — | **N/A (not run)** | allocator hook not instrumented (Phase 1) |
| write amplification | 1M | — | **N/A (not run)** | needs the storage-substrate measurements |

## 12. Reproducing these numbers

When prototypes are implemented and run:

1. Run the benchmark on a frozen, characterized host (`environment.md`).
2. Record exact command, commit hash, config, and `ENV-ID`.
3. Replace the corresponding `pending` / `—` cells with the measured values.
4. Keep the `methodology.md` §5 fairness rules and the §4 caveats above visible for any
   comparison row.
5. Never back-fill cells from expectation or from another system's published numbers.

### 12.1 Tier gate and reproduction commands (P1.3 rows)

Every Exp4–Exp7 / REC-4 / REC-6 row above is the **reduced tier**. Reproduction:

```
cargo bench -p redunt-bench --bench projections
cargo bench -p redunt-bench --bench query_mimic
cargo bench -p redunt-bench --bench scaling
cargo bench -p redunt-bench --bench partitioning
cargo bench -p redunt-bench --bench record_format
```

The reduced tier is the default; the **heavy** tier (the larger 100k/1M-scale datasets written
into each harness through `redunt_bench::tiers::pick`) is opt-in:

```
REDUNT_BENCH_TIER=full cargo bench -p redunt-bench --bench scaling     # or REDUNT_BENCH_FULL=1
```

The heavy tier was **not** run here (see §12.2). The two tiers differ **only** in input size —
the benchmark logic is identical.

### 12.2 Limitations (read with §7–§11)

- **Reduced tier only.** The 100k/1M/10M template rows are **N/A (not run)** on this
  shared 2-vCPU / 3.8 GiB guest (~2.1 GiB free disk); no value is extrapolated to them.
  Scaling claims beyond the reduced tier require an actual run (`methodology.md` §4
  anti-extrapolation rule).
- **In-process engines.** The projection/query/scaling rows use `MemoryStore` and isolate
  ReduntDB's own cost; they are **not** durability results (WAL `fsync` is still paid, but no
  durable engine commit). The partitioning row is a pure (IO-free) simulator.
- **Single host, single run.** Absolute values are host-specific and best compared **within**
  this run (`environment.md` §7); the guest is shared and un-pinnable.
- **Non-separable scenarios.** Exp4's one-to-many / high-update / multi-dependent shapes and the
  per-sync-mode lag distribution, Exp5's 1M tier, Exp6's shard-per-core shape, and REC-4's
  physical insert-hotspot + 12-byte-id storage are **not** measured (marked N/A above, each with
  its reason).

## References

- PLAN.md §11 (experiments), §12 (benchmarking), §12.1–§12.3, §14.
- `docs/plans/benchmarks/methodology.md` (dimensions, report format, fairness).
- `docs/plans/benchmarks/environment.md` (host record template).
- `docs/plans/benchmarks/conclusions.md` (what the data decides).
- `docs/plans/experiments/*` (per-experiment designs).
- Raw P1.3 outputs: `docs/plans/benchmarks/raw/{projections,query-mimic,scaling,partitioning,record-format}-p1.3-2026-12-17.txt`.
