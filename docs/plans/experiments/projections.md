# ReduntDB — Experiment 4: Projection Engine

> **Experiment number:** 4 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 4, §12.1; ADR-006;
> `docs/plans/architecture/projection-engine.md`, `docs/plans/architecture/transaction-model.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (PLAN.md §12.3, §14).
> **This is the most important Phase-0 experiment** (`PLAN.md` §11 Exp.4): projections are
> ReduntDB's defining feature.

## 1. Objective

Validate that ReduntDB's first-class physical projections — declaratively declared,
lineage-tracked, incrementally maintained read models with configurable sync modes and lag
tracking — can be created, backfilled, and kept correct under live source updates, deletes,
computed fields, and crash recovery, and that incremental maintenance beats full recomputation
on the workloads that matter.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** a change-event-driven incremental projection pipeline
(source commit → change event → dependency registry → affected-row resolver → incremental
planner → projection + index update, `projection-engine.md` §4.1) maintains `order_flat`
correctly with cost proportional to the **change**, not to the dataset size, and recovers
deterministically after an interruption.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | Lineage/dependency lookup may miss or over-select affected projections/columns | `projection-engine.md` §2, §4.2 |
| R2 | Incremental aggregates (COUNT/SUM) may drift or double-count on retries/deletes | `projection-engine.md` §3B |
| R3 | A single-field update may trigger unnecessary recomputation (whole-record rewrite) | `projection-engine.md` §4.4 |
| R4 | Delete propagation / tombstone retraction may be inconsistent | `projection-engine.md` §4.3 (req. 6) |
| R5 | Backfill coexisting with live writes may lose or reorder updates | `projection-engine.md` §7 |
| R6 | Crash between pipeline stages may corrupt or lag projection state | `projection-engine.md` §4.3 (req. 8), §7 |
| R7 | High-fan-out changes may block ordinary writes | `projection-engine.md` §10 |

## 3. Features to implement (PLAN.md §11 Exp.4)

| # | Feature | Notes |
|---|---------|-------|
| 1 | Projection schema declaration | `CREATE PROJECTION order_flat (...)` |
| 2 | Source-to-projection field mappings | `REFERENCES ... VIA ...` (materialization, not FK) |
| 3 | Column lineage metadata | catalog entry per destination column (§2 `projection-engine.md`) |
| 4 | Initial backfill | snapshot at `CommitTs T0`, state `BUILDING → CATCHING_UP → ONLINE` |
| 5 | Incremental source updates | apply per-column deltas only |
| 6 | Delete propagation | tombstone → aggregate retraction |
| 7 | Computed fields | incremental COUNT / SUM accumulators |
| 8 | Dependency lookup | `(table, column) → affected projections/columns` |
| 9 | Projection indexes | independent indexes over `order_flat` (ADR-004) |
| 10 | Projection lag tracking | last applied commit, version, pending, lag, failures |

`SYNC ATOMIC` / `SYNC ASYNC` / `SYNC DEFERRED` mode selection is implemented at least for the
maintained path, with lag metadata exposed (`projection-engine.md` §5).

## 4. Test / scenario procedure (exact 12-step scenario, PLAN.md §11 Exp.4)

The canonical source tables (`users`, `orders`, `order_items`) and projection (`order_flat`)
are the ones in `projection-engine.md` §1.1.

1. **Insert a user** (`users` row with name, email).
2. **Insert an order** (`orders` row referencing the user via `user_id`).
3. **Insert multiple order items** (`order_items` rows referencing the order).
4. **Build the projection** — backfill `order_flat`; expect `BUILDING → CATCHING_UP → ONLINE`.
5. **Update the user's name** (`users.name`).
6. **Verify dependent projection values are updated** — `order_flat.customer_name` (and any
   other projection column with lineage from `users.name`) reflects the new name.
7. **Update an order total** (`orders.total`).
8. **Verify only affected projection fields are recomputed** — `total` changes; unrelated
   columns (e.g. `customer_name`, `item_count`) are not re-derived (R3).
9. **Delete an order item** (`order_items` tombstone).
10. **Verify relevant aggregates are updated** — `item_count` decremented, `subtotal` reduced
    (retraction via tombstone) (R2/R4).
11. **Simulate process interruption** — kill mid-pipeline (between change event, resolver, and
    apply) and mid-backfill.
12. **Recover and verify synchronization correctness** — resume from the last applied source
    commit; projection converges to the correct state with no lost or double-applied updates.

Additional checks: repeat steps under `SYNC ATOMIC` and `SYNC ASYNC`; assert lag metadata is
accurate and that a stale projection is never reported as current.

## 5. What will be measured

- Projection creation time (declaration → `ONLINE`).
- Initial backfill throughput (projection rows/sec, source rows/sec scanned).
- Incremental update throughput (updates/sec; per-column vs. whole-record cost).
- **Write amplification** (logical change vs. physical bytes written) — full vs. incremental.
- Read latency on `order_flat`, indexed (p50/p95/p99).
- Projection lag: `pending_changes`, `sync_lag` (commit-ts delta), under load.
- Memory consumption (accumulators, dependency registry, backfill buffers).
- CPU consumption during backfill, incremental maintenance, and recovery.
- Recompute scope per change: columns touched / rows touched (relates to R3).
- §12.1 dimensions applicable: projection maintenance throughput, projection lag, storage size,
  memory consumption, CPU utilization, write amplification, records read/updated per second.

## 6. Datasets and scale targets (PLAN.md §12.2)

For projections, the dataset mix must include the relational shapes below, at each scale:

| Shape | Example | Purpose |
|-------|---------|---------|
| Small one-to-one | user ↔ profile | trivial maintenance |
| One-to-many | order → items | aggregate maintenance (`item_count`, `subtotal`) |
| Large fan-out | user → many orders → many items | R7 back-pressure / colocation |
| High-update source | frequently changing `users.name` | incremental update path |
| Large child collection | order → many items | should steer to query-backed fields |

| Scale | users | orders | order_items |
|-------|-------|--------|-------------|
| P-S | 1,000 | 10,000 | 50,000 |
| P-M | 10,000 | 100,000 | 500,000 |
| P-L | 100,000 | 1,000,000 | 5,000,000 |
| P-XL | where hardware permits | — | — |

Do not extrapolate results from the smallest scale to 100M+ records (`PLAN.md` §12.2).

## 7. Comparison baselines

- **Full recomputation vs. incremental maintenance** (the primary comparison, `PLAN.md` §11
  Exp.4): recompute all of `order_flat` on each source change vs. apply a delta.
- **Sync modes:** `SYNC ATOMIC` vs. `SYNC ASYNC` vs. `SYNC DEFERRED` write-path cost and lag.
- **Projection read vs. equivalent on-the-fly join** across the source tables (does
  materialization buy the expected read speedup?).
- Where practical, compare projection-maintenance workloads against **Materialize**
  (`PLAN.md` §12.3); if not practical, document why. Fairness: equivalent data volumes,
  update rates, and durability settings.

## 8. Method and tooling

- **Benchmark harness:** `criterion` for backfill, incremental-update, and read micro/macro
  benchmarks; latency reported as p50/p95/p99.
- **Correctness:** `proptest` for randomized update/delete sequences asserting projection state
  equals a reference full-recompute; differential tests for lineage (affected-column set).
- **Crash testing:** external harness killing the process at defined pipeline stages;
  verify resume-from-last-applied-commit convergence (steps 11–12).
- **Instrumentation:** `tracing`/`metrics` for per-stage timing, pending/lag counters, physical
  bytes written (write amplification), and CPU/memory sampling.
- **Reporting:** dataset scale, mode, update rate, throughput, lag, hardware, OS, Rust and
  dependency versions. Described, not executed here.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** incremental maintenance cost scales with the change size, not
  the dataset; a single-field update touches only dependent columns/rows; deletes retract
  aggregates correctly; recovery converges without lost or duplicated updates; lag is accurate.
- **What would falsify the hypothesis:**
  - Incremental maintenance is not materially cheaper than full recompute at P-L/P-XL (the core
    value proposition fails).
  - A one-field update re-derives unrelated columns or the whole record (R3).
  - Aggregates drift or double-count after retries/deletes (R2/R4).
  - Lineage over-selects or misses affected projections (R1).
  - Recovery re-applies or drops updates, or the projection cannot converge (R6).
  - High-fan-out updates block ordinary writes (R7).
- A negative result is valuable and feeds ADR-006 and the Phase-1 projection design
  (`PLAN.md` §19).

## 10. Risks and limitations of the prototype

- Only the field categories in `projection-engine.md` §3 are prototyped; query-backed fields
  are a separate experiment (Exp.5) and are exercised here only as a boundary.
- Incremental aggregates are limited to decomposable functions (COUNT/SUM/MIN/MAX; AVG from
  `(sum,count)`); order-dependent aggregates (e.g. median) are out of scope.
- High-fan-out handling is a research stub with bounded, back-pressured batches; unbounded
  fan-out is represented by lag, not fully solved (`projection-engine.md` §10).
- Blue/green rebuild (`projection-engine.md` §9) is implemented minimally, if at all.
- Single-node, colocated by default (`projection-engine.md` §11); cross-partition projection
  maintenance is deferred.
- "Physical rewrite vs. logical work" (`projection-engine.md` §4.4): the metric of interest is
  avoided computation/index maintenance, not in-place byte updates — do not misreport.

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Projection creation time | pending | pending — prototype not yet implemented |
| Backfill throughput (rows/sec) | pending | pending — prototype not yet implemented |
| Incremental update throughput | pending | pending — prototype not yet implemented |
| Write amplification (incremental) | pending | pending — prototype not yet implemented |
| Write amplification (full recompute) | pending | pending — prototype not yet implemented |
| Read latency `order_flat` (p50/p95/p99) | pending | pending — prototype not yet implemented |
| Projection lag under load | pending | pending — prototype not yet implemented |
| `pending_changes` / `failed_update_count` | pending | pending — prototype not yet implemented |
| Recompute scope (columns/rows per change) | pending | pending — prototype not yet implemented |
| Memory consumption | pending | pending — prototype not yet implemented |
| CPU consumption (backfill / maintenance) | pending | pending — prototype not yet implemented |
| Recovery convergence (steps 11–12) | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §5 (projections), §11 Experiment 4, §12 (benchmarking), §14 (constraints).
- ADR-006 Projection engine — `docs/plans/decisions/ADR-006-projection-engine.md`.
- `docs/plans/architecture/projection-engine.md` — lineage, field categories, pipeline, sync modes,
  lag metadata, backfill, rebuilds, high-fan-out.
- `docs/plans/architecture/transaction-model.md` §6 — projection consistency interaction, TXN-5/§6.3.
- `docs/inspirations/materialize.md` — incremental view maintenance; recovery by reconstitution.
- McSherry et al. *Differential Dataflow.* CIDR 2013.
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Gupta & Mumick. *Maintenance of Materialized Views: Problems, Techniques, and Applications.*
  IEEE Data Eng. Bull. 1995.
- Materialize documentation — https://materialize.com/docs/
