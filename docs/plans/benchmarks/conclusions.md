# ReduntDB — Benchmark Conclusions

> Status: Phase 1 (P1.3) — **Experiments 1–7 all have measured results** (Exp1/2 at the S tier
> under `env-phase0-2026-12-17-a`; Exp3 under `env-phase0-2026-12-17-b`; Exp4–Exp7 + REC-4/REC-6
> at the **reduced tier** under `env-phase1-2026-12-17-a`). §4 now holds findings F1–F12 backed by
> `results.md` §3–§11. Findings are scoped to **one shared 2-vCPU guest** and to the measured
> tiers; they are **facts about these runs**, not general verdicts, and the §1 prohibitions below
> still bind any claim beyond them. The larger 100k/1M/10M tiers are **N/A** on this host — no
> value is extrapolated to them.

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
| UUIDv7 vs ObjectId-like IDs | Exp1 insert-throughput + index-size + cache-locality runs; REC-4 routing spread (Exp7) | **partial — routing spread measured** (`results.md` §10): UUIDv7 routes across all VPs, no left-most hotspot; insert-throughput / 12-byte-id storage / physical locality still open |
| Index write overhead | Exp2 index-update-overhead (write + N indexes) | **partial — S tier measured** (`results.md` §5.2): near-linear in index count |
| Incremental vs recompute projections | Exp4 incremental vs full-recompute | **measured (reduced tier)** (`results.md` §7): single-change incremental ≈10³× less work than a full recompute; ≈2.1× for a 500-change batch |
| Keyset vs offset pagination | Exp5 first/next/random page, indexed vs unindexed | **measured (reduced tier)** (`results.md` §8): keyset pages 8–17 µs; declaring the index is 61× faster than a full scan. Offset pagination itself not compared |
| Shard scaling | Exp6 throughput-vs-thread-count scaling runs | **measured (single-node, reduced tier)** (`results.md` §9): throughput peaks at T=1 and falls with more threads on this 2-vCPU guest; shard-per-core shape is P1.5 |
| Records moved on rebalance | Exp7 node add/remove under stable hashing vs modulo | **measured (reduced tier)** (`results.md` §10): rendezvous moves ≈11.3 % (`1/(N+1)`) vs modulo ≈88.9 % |
| WAL throughput / durability cost | Exp3 WAL throughput under matched fsync policies | **measured** (`results.md` §6): raw WAL commit `fsync` p50 ≈2.2 ms dominates every durable commit |
| Recovery time | Exp3 crash-recovery timing | **measured** (`results.md` §6 + P1.2 report): replay rates + idempotent crash recovery |
| Projection lag contract (ATOMIC/ASYNC/DEFERRED) | Exp4 lag measurement per sync mode | **partial — lag read measured** (`results.md` §7): 1.35 µs p50 to read lag state; per-sync-mode lag distribution not measured |
| Record-format reference (REC-6) | JSON text vs format v1: size + encode/decode | **measured (reduced tier)** (`results.md` §3.3): binary 2.2–2.35× smaller; JSON encode ≈16×, JSON parse ≈3.1× the binary cost |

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
| F8 | **Incremental projection maintenance beats full recompute decisively for a single change, and narrowly for a batch.** A single source change costs p50 **7.62 µs**; a full recompute of the 2,500-row dataset costs ≈**8.1 ms** at the measured **309,105 rows/s** (≈**10³×** less work). For a 500-change batch the two converge: ≈3.8 ms incremental vs ≈8.1 ms recompute (≈**2.1×**). Ratios derived from the two measured rates, not a separate run. | `results.md` §7 | Medium (reduced tier; single host) | ADR-006, PLAN.md §5.4 |
| F9 | **Declaring the supporting index is 61× faster than a full scan for a query-backed `QUERY MIMIC` page.** Ordered-equality keyset page p50 **10.18 µs** vs unindexed full-scan + residual-filter **789.72 µs** on 8,000 children; keyset first/next/random pages are 8–17 µs. | `results.md` §8 | Medium-high (8,000 rows, n large) | ADR-004, ADR-006 |
| F10 | **On this 2-vCPU guest, transaction throughput is highest at T=1 and falls as threads increase** (reads 2.02 M → 0.30 M/s; writes 1,426 → 293 tx/s, T=1→T=8). The single-node engine takes **no read lock** (readers scale independently at T≤2); the only cross-transaction lock is the commit critical section, so the tail (p99) climbs under oversubscription. A host property, not a scaling law. | `results.md` §9 | Medium (single host; small dataset) | ADR-005, ADR-008 (P1.5) |
| F11 | **Rendezvous (HRW) routing moves ≈1/(N+1) of the space on a node add; `hash % node_count` moves ≈89 %.** On 4,096 VPs / 8→9 nodes: rendezvous **462/4,096 (0.1128)** vs modulo **3,643/4,096 (0.8894)** — the near-total churn the design avoids; the router stays modulo-free. Both key families route near-uniformly (max/mean 1.72–2.01×); UUIDv7 shows **no** left-most routing hotspot. | `results.md` §10 | High (deterministic simulator) | ADR-007, ADR-002 |
| F12 | **The bespoke binary record format is smaller and faster than JSON text for the same typed records.** Binary is **2.2× smaller** on the ADR-003 §9.2 worked example (78 B vs 172 B) and **2.35×** on the 1,000-record synthetic mix (90.3 B vs 212.2 B); JSON serialize is **≈16×** the binary encode and JSON parse **≈3.1×** the binary decode at p50 (parse is a lower bound). Supports retaining format v1; JSON stays only the bounded `JSON(n)` field type. | `results.md` §3.3 | Medium (reduced tier; text reference) | ADR-003 (REC-6) |

## 4b. Limitations (must be read with every finding above)

- **One host, two tiers, one seed.** Only the shared, un-pinnable 2-vCPU guest was used:
  the `S` = 10,000-record tier (`env-phase0-2026-12-17-a`) for Exp1/Exp2, the M3 transaction
  engine (`env-phase0-2026-12-17-b`) for Exp3, and the **reduced tier** for Exp4–Exp7 /
  REC-4 / REC-6 (`env-phase1-2026-12-17-a`; plus the M1/M2 1,000-record runs). The larger
  100k/1M/10M tiers are **N/A (not run)** at this tier; no cold-cache runs. F10's
  thread-scaling row *is* the concurrency measurement (Exp6), but it is single-node and
  reduced-tier only.
- **Durability matched only per *kind*:** "one sync per write" is shared, but the sync call
  differs (redb `fsync` vs Fjall `fdatasync`); rows are not byte-for-byte equivalent configs.
- **`batch_insert` and `recovery` are single-sample** — no percentiles, no error bars.
- **RocksDB was not run** (C++ build + ~2.1 GiB free disk). No result is inferred for it.
- **Absolute values are host-specific**; use them for **relative** comparison within this run
  only (`environment.md` §7). The sandbox has since been rescheduled onto a different guest of
  the same family, which is exactly why a new `ENV-ID` was assigned.
- **Unresolved questions:** (i) does F1/F2 hold at 1M/10M scale and with a real WAL (Exp3)? (ii)
  is Fjall's reopen cost (F4) amortizable or structural? (iii) does the near-linear index-write
  scaling (F6) hold for composite/covering indexes? (iv) does point-read ranking (F3) survive a
  dataset that exceeds RAM? (v) does the incremental-vs-recompute crossover (F8) move for
  one-to-many / high-update / multi-dependent shapes (not separated at the reduced tier)? (vi)
  does the T=1 throughput peak (F10) persist once the shard-per-core runtime (ADR-008) is
  measured in P1.5? (vii) does the 61× index advantage (F9) hold at the 1M tier?

Guidelines for populating §4:

- Record **facts** (what was measured) separately from **recommendations** (what to do),
  per PLAN.md §13.
- Report negative findings; a failed experiment that prevents an expensive mistake is a valid
  result (PLAN.md §19).
- Do not upgrade a provisional decision to final on the strength of a single unreplicated run.
- Any conclusion that depends on extrapolation beyond the measured dataset size must be
  labeled as an unverified projection (PLAN.md §12.2).

## 5. Current state of conclusions

- **Conclusion now rests on measurement across all seven experiments** (F1–F12, §4): Exp1/Exp2
  at the S tier, Exp3 on the M3 engine, and Exp4–Exp7 / REC-4 / REC-6 at the **reduced tier**
  (P1.3). Nothing beyond those tiers is concluded, and no ADR recommendation is upgraded on the
  strength of a single unreplicated run.
- **ADR-001 (redb substrate) is not changed:** the S-tier results neither contradict nor
  newly justify redb's selection. redb's durability and range-scan behaviour are competitive;
  Fjall's reopen latency (F4) is a point in redb's favour on this host, but the dataset is
  small and single-sample. The recommendation stays **Provisional**, and this iteration records
  the evidence rather than acting on it.
- **ADR-003 (record format) is not changed:** the REC-6 measurement (F12) supports retaining the
  bespoke binary layout over JSON text (smaller, faster to encode/decode for typed records); the
  outcome is **recorded, not applied**, on a single reduced-tier run (ADR-003 §Outcome).
- **ADR-007 (partitioning) gains measured support:** F11 confirms rendezvous HRW moves only
  ≈1/(N+1) of the space on a node change vs ≈89 % for modulo — the design property the router
  relies on — and that UUIDv7 IDs route without a left-most hotspot (recording REC-4's routing
  half; the physical insert-hotspot half stays open, ADR-002).
- **ADR-009 (version-key encoding)** was added in a prior iteration on the strength of an
  *encoding-correctness* property test (not a benchmark) — see that ADR.
- The questions and gating table remain stable; the rows still marked `pending`/`partial` will be
  answered only by real runs at the remaining tiers (100k/1M/10M) and, for the shard-per-core
  shape, by P1.5.

## References

- PLAN.md §4.1 (IDs), §5.4 (projection maintenance), §5.3 (query-backed fields), §7.3 (index
  maintenance), §8.2/§8.6 (partitioning/rebalancing), §9 (storage engines), §10.1
  (shard-per-core), §12 (benchmarking), §13 (decision questions), §14, §19.
- `docs/plans/benchmarks/methodology.md` (dimensions, datasets, fairness).
- `docs/plans/benchmarks/environment.md` (host record).
- `docs/plans/benchmarks/results.md` (measured results — §3–§11).
- `docs/plans/architecture/reduntdb-overview.md` §3 (ADR index).
