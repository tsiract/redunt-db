# ReduntDB — Experiment 2: Indexing

> **Experiment number:** 2 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 2, §12.1; ADR-004;
> `docs/plans/architecture/indexing.md`, `docs/plans/architecture/storage-engine.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (PLAN.md §12.3, §14).

## 1. Objective

Validate that ReduntDB's modular, independent index architecture (ADR-004) provides the
required access shapes — point lookup by ID, hash equality, ordered/range scans, composite
prefix filtering, and covering reads — over the canonical order-preserving `IndexKey`, with a
measurable read benefit that justifies the index-maintenance write overhead.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** specialized indexes behind a shared `IndexKey` contract deliver
large, predictable read improvements (point and range) while keeping index-maintenance write
overhead bounded and measurable, and the hash index and ordered index provably agree on key
equality and ordering.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | Hash (equality) and ordered (range) indexes may disagree on key bytes → wrong results | `indexing.md` §3 (IDX-1) |
| R2 | Commit-time index maintenance inflates write amplification beyond tolerability | `indexing.md` §6 (IDX-4) |
| R3 | Composite-key component ordering heuristic may be wasted if mis-ordered | `indexing.md` §5 (IDX-3) |
| R4 | Online/concurrent index build may not be crash-safe at prototype scale | `indexing.md` §7 (IDX-5) |
| R5 | Index entries sharing the record keyspace may add contention/locality cost | `indexing.md` §11 |

## 3. Features to implement (PLAN.md §11 Exp.2)

| # | Index / capability | Serves |
|---|--------------------|--------|
| 1 | Primary ID index | Point lookup by UUIDv7; ordered id scans |
| 2 | Hash index | Equality on a single non-id field |
| 3 | B-tree / ordered index | Range + ordered scan |
| 4 | Composite index | Equality + range on leading components (leftmost prefix) |
| 5 | Range queries | Bounded/unbounded scans over an ordered index |
| 6 | Canonical `IndexKey` codec | Shared, order-preserving encoding for all kinds |
| 7 | `Index` trait | Build / probe / range scan / cover / maintain-on-commit / rebuild |

Unindexed execution paths are implemented as the baseline for the read comparison.

## 4. Test / scenario procedure

1. Implement the canonical `IndexKey` encoder (`indexing.md` §3.1) and verify the contract:
   `a < b` (natural order) iff `encode(a)` byte-lexicographically precedes `encode(b)`, and
   `encode(a) == encode(b)` iff `a == b`. Fuzz with `proptest`.
2. Build each index kind over generated datasets (§6) using the record store from Exp.1.
3. Measure **random lookup**: probe by ID and by hashed field, indexed vs. unindexed (full scan).
4. Measure **ordered lookup** and **range scans** of varying selectivity over the ordered index.
5. Measure **prefix lookup** on a composite index (leftmost-prefix scans).
6. Measure **composite filtering** on a multi-field predicate, comparing a composite index
   against separate single-field indexes / scan.
7. Measure **index creation** time and cost (bulk build) at each dataset scale.
8. Measure **index update overhead**: insert/update/delete throughput with 0, 1, and k indexes.
9. Measure **covering** behaviour: index-only read vs. index + record fetch.
10. Run a crash-during-build test for the concurrent-build path (R4).

## 5. What will be measured

- Random (point) lookup latency and throughput, indexed vs. unindexed.
- Ordered lookup and range-scan throughput at each selectivity; scan latency percentiles.
- Prefix-lookup and composite-filter throughput.
- Index creation time and I/O cost by dataset size.
- Index update overhead (write amplification added per index; delta vs. index count).
- Index size (bytes/entry, total) and covering-vs-fetch read cost.
- §12.1 dimensions applicable: indexed query latency, range scan throughput, index size,
  storage size, memory consumption, write amplification, CPU utilization.
- All latency reported as p50/p95/p99 (`PLAN.md` §12.1).

## 6. Datasets and scale targets

| Dataset | Records | Purpose |
|---------|---------|---------|
| I-S | 10,000 | correctness, fuzzing |
| I-M | 100,000 | stable signal |
| I-L | 1,000,000 | index size / range-scan pressure |
| I-XL | 10,000,000 | where hardware permits |

Workload shapes: (a) high-cardinality equality field; (b) low-cardinality equality field;
(c) ordered timestamp/UUIDv7 field for range scans; (d) composite `(user_id, status)` for
prefix + filter. Include a high-update variant to stress index maintenance.

## 7. Comparison baselines

- **Indexed vs. unindexed** execution of the same query (primary baseline, `PLAN.md` §11).
- **Hash vs. ordered** index for equality workloads (does the cheaper structure win?).
- **Composite vs. single-field** indexes for multi-predicate filters.
- **Covering vs. index + record fetch** for the same projection of columns.
- Where practical, compare against an existing engine's secondary indexes (redb / SQLite) using
  equivalent data types, index definitions, and durability settings — fairness rules per
  `PLAN.md` §12.3.

## 8. Method and tooling

- **Benchmark harness:** `criterion`, with warmup and statistical comparison between indexed
  and unindexed runs.
- **Correctness:** `proptest` to assert the `IndexKey` order/equality contract; differential
  tests that a range scan returns exactly the records an equivalent full scan returns.
- **Instrumentation:** `metrics`/`tracing` for latency and throughput; entry-size accounting for
  index size; byte counters for write amplification.
- **Reporting:** p50/p95/p99, throughput, dataset size, index definition, hardware, OS, Rust and
  dependency versions, durability mode. Described, not executed here.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** hash index is cheapest for equality; ordered index dominates
  for ranges; composite prefix scans scale with prefix selectivity; covering reads avoid the
  record fetch; the shared `IndexKey` guarantees hash/ordered agreement.
- **What would falsify the hypothesis:**
  - Hash and ordered indexes produce divergent results for the same key (R1).
  - Index update overhead scales so sharply that read gains are not worth it (R2), or the
    overhead is not bounded by index count.
  - Composite indexes yield no usable prefix for the intended query shapes (R3).
  - The concurrent/online build is not crash-safe (R4) → fall back to blocking build.
- Negative results feed ADR-004 and the planner design (`indexing.md` §10).

## 10. Risks and limitations of the prototype

- Statistics/selectivity estimation and cost-based planning are out of scope for this
  experiment; index selection is manual.
- Only the Phase-0 index set is prototyped; full-text, inverted, geospatial, bitmap, and
  learned indexes are deferred (`indexing.md` §9).
- Index GC tied to MVCC reclamation (Exp.1/Exp.3) may be simplified, so steady-state size
  numbers could be optimistic.
- Concurrent-build crash safety is a research stub, not a production mechanism.
- Single-node only; indexes are not validated against partitioning colocality (deferred).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Random lookup — indexed throughput | pending | pending — prototype not yet implemented |
| Random lookup — unindexed throughput | pending | pending — prototype not yet implemented |
| Ordered lookup throughput | pending | pending — prototype not yet implemented |
| Prefix lookup throughput (composite) | pending | pending — prototype not yet implemented |
| Composite filter throughput | pending | pending — prototype not yet implemented |
| Range-scan throughput (various selectivity) | pending | pending — prototype not yet implemented |
| Range-scan p99 latency | pending | pending — prototype not yet implemented |
| Index creation time (I-M) | pending | pending — prototype not yet implemented |
| Index update overhead (per index) | pending | pending — prototype not yet implemented |
| Index size (bytes/entry) | pending | pending — prototype not yet implemented |
| Covering vs. fetch read cost | pending | pending — prototype not yet implemented |
| Write amplification vs. index count | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §7 (indexing), §11 Experiment 2, §12 (benchmarking), §14 (constraints).
- ADR-004 Indexing — `docs/plans/decisions/ADR-004-indexing.md`.
- `docs/plans/architecture/indexing.md` — `IndexKey` contract, `Index` trait, IDX-1..IDX-9.
- `docs/plans/architecture/storage-engine.md` — KV substrate and index keyspace.
- `docs/inspirations/foundationdb.md` §2/§4, `tikv.md` §4, `postgresql.md` §4, `mongodb.md` §4.
- Selinger, P. et al. *Access Path Selection in a Relational Database Management System.* SIGMOD 1979.
- Lehman, P. L., Yao, S. B. *Efficient Locking for Concurrent Operations on B-Trees.* ACM TODS 1981.
- PostgreSQL — *Index Types.* https://www.postgresql.org/docs/current/indexes-types.html
- Criterion.rs — statistics-driven benchmarking. https://github.com/bheisler/criterion.rs
