# ReduntDB — Experiment 5: Query-Backed Fields (`order_flat.all_items`)

> **Experiment number:** 5 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 5, §5.3D, §12.1; ADR-004, ADR-006, ADR-008;
> `docs/plans/architecture/projection-engine.md` §3D, `docs/plans/architecture/query-execution.md` §3 (QE-2).
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (`PLAN.md` §12.3, §14).

## 1. Objective

Prototype the **query-backed field** `order_flat.all_items` and validate that a large child
collection can be served **without embedding child records** — by resolving a stored *compiled
query definition* into an **indexed, filterable, sortable, paginated, keyset-cursored, limited,
timeout-bounded, snapshot-aware** source-table query, with memory bounded by the page size and
**independent of the total number of children**.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** storing a compiled query definition (not embedded rows, not an array
of pointers) and resolving it on demand through an index like
`idx_order_items_order_id_id ON order_items(order_id, id)` keeps first-page latency low and
bounded regardless of child-collection size, while keyset pagination keeps per-request memory
`O(page)` — even when a single parent has ~1,000,000 children.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | A "query-backed field" silently degenerates into embedding/returning the whole collection | `PLAN.md` §5.3D; overview §4 ("never embed huge child collections") |
| R2 | An index does **not** make returning 1M rows cheap — pagination is mandatory, not optional | `PLAN.md` §5.3D |
| R3 | Keyset cursors degrade toward `OFFSET` behaviour or are not stable under concurrent writes | `query-execution.md` §3.1 |
| R4 | Without the index, retrieval collapses to a full scan; the planner must never pick a scan when a prefix index exists | `query-execution.md` §4 (QE-3/QE-4) |
| R5 | Timeouts/resource limits are not enforced, so a pathological query can monopolize a shard | ADR-008 bounded work; `query-execution.md` §3 |

## 3. Features to implement (`PLAN.md` §11 Exp.5)

| # | Feature | Notes |
|---|---------|-------|
| 1 | `QUERY MIMIC` declaration | Stores a **compiled query definition** in catalog metadata only (ADR-006 §3D) |
| 2 | Indexed filtering | Predicate pushdown into the source index (ADR-004) |
| 3 | Sorting | Ordered index order when the sort key is an index prefix; else explicit sort |
| 4 | Pagination | Mandatory; never "return all rows" |
| 5 | Keyset cursors | Opaque cursor carrying the last `(order_id, id)`; strict `id > last` predicate |
| 6 | Limits | Explicit `LIMIT`/`FETCH`, enforced server-side |
| 7 | Query timeouts | Hard deadline with cancellation |
| 8 | Snapshot-aware reads | Cursor pins a `CommitTs` so successive pages are mutually consistent (ADR-005) |
| 9 | Resource limits | Row/byte ceilings enforced per request |

A minimal resolver + `.all_items` member accessor is part of the prototype; the field is
exposed as a **dedicated query API**, never as a pretend ordinary column (`query-execution.md` §3).

## 4. Test / scenario procedure

1. Define sources `orders` and `order_items`; build `idx_order_items_order_id_id ON
   order_items(order_id, id)` (ADR-004) and a projection `order_flat` whose `all_items` column
   is `QUERY MIMIC FROM order_items WHERE order_items.order_id = order_flat.order_id`.
2. Confirm at the catalog level that only the **compiled definition** is persisted — inspect the
   stored catalog bytes and assert no child rows/pointers are embedded (R1).
3. Generate the dataset in §6: ≥ 1,000,000 child records across many parents plus at least one
   **hot parent** carrying a very large child count.
4. Resolve a parent by `order_id` (one indexed point read) to obtain a cursor seed.
5. Retrieve **first 100** children via `LIMIT 100` (keyset, `ORDER BY (order_id, id)`).
6. Retrieve the **next 100** using the key from step 5 (strict `id > last_seen`).
7. Retrieve several **random pages** via freshly seeded keyset cursors.
8. Repeat steps 5–7 **with and without the index** and record the difference (R4).
9. Run page retrieval against the **hot parent** with a small page size; confirm peak memory
   tracks the page size, not the child count (R1, R2).
10. Issue a deliberately expensive query (no usable index) with a short timeout; confirm it is
    cancelled within the deadline and that shard state is unaffected (R5).
11. Attempt a naive unlimited fetch over the hot parent; confirm the resource limit/timeout
    rejects or streams it rather than exhausting memory (R2, R5).
12. Verify cursor consistency: pin a `CommitTs`, mutate children between pages, and confirm the
    pinned cursor still returns a self-consistent sequence (R3).
13. Record raw results under `docs/plans/benchmarks/`; do not summarize away the configuration.

## 5. What will be measured

- First-page / next-page / random-page query latency: p50, p95, p99 (`PLAN.md` §12.1).
- Latency as a function of page index (does keyset stay flat while `OFFSET` would grow?).
- Peak and steady memory per request (RSS / allocation) — goal: `O(page size)`, not `O(children)`.
- Rows scanned vs. rows returned; bytes read per request.
- Indexed vs. unindexed retrieval cost ratio (index seek vs. full scan).
- Cursor correctness: page-sequence consistency under concurrent mutation; resume behaviour.
- Timeout enforcement latency and outcome of the unlimited-fetch attempt.
- Catalog definition size (bytes of the stored compiled query).

## 6. Datasets and scale targets

| Dataset | Child records | Purpose |
|---------|---------------|---------|
| D-M | 100,000 | stable first/next/random-page signal |
| D-L | **1,000,000** | required scale target for this experiment (`PLAN.md` §11 Exp.5) |
| D-XL | ≥ 1,000,000 with hot parent | hot-parent memory/timeout behaviour (child count in the high 10⁵–10⁶ range) |

Distribution: many parents with small child counts plus a small number of **hot parents**;
include uniform and skewed (Zipf-like) `order_id` distributions. Do not extrapolate from the
smallest dataset (`PLAN.md` §12.2).

## 7. Comparison baselines

- **Indexed vs. unindexed** retrieval of the same query (the primary comparison, R4).
- **Keyset pagination vs. `OFFSET` pagination** for random-page access (R3).
- **Rejected anti-pattern as a bound reference:** an embedded-child projection (rows physically
  embedded in the parent) — measured only to demonstrate its size/latency blow-up, never adopted
  (`PLAN.md` §5.3D; overview §4).
- **External reference (where practical):** PostgreSQL or MongoDB equivalent paginated child
  retrieval, with matched indexes and durability. If it cannot be performed, document why
  (`PLAN.md` §12.3).

## 8. Method and tooling

- **Benchmark harness:** `criterion` for latency distributions; a small cursor-driven scenario
  runner for first/next/random-page sequences.
- **Correctness:** `proptest` for cursor invariants (monotonic keys, no gaps/duplicates, stable
  ordering); unit + integration tests per `PLAN.md` §16.
- **Instrumentation:** `tracing` + `metrics` for latency/rows/bytes; OS-level RSS sampling for
  memory; catalog byte inspection for R1.
- **Reporting:** record p50/p95/p99, throughput, dataset size, hardware, OS, Rust version,
  dependency versions, and benchmark configuration (`PLAN.md` §12.1).
- Nothing here is executed by this document — it describes *how* it will be run.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** with the index, first/next/random-page latency is low and
  roughly **flat in page index**; memory is `O(page)` and independent of child count; the index
  is orders of magnitude cheaper than a scan for first-page access; timeouts and resource limits
  reliably stop pathological queries.
- **What would falsify the hypothesis:**
  - Request memory (or latency) scales with the **total child count** rather than the page size — the
    field is effectively embedding/returning the collection (R1, R2).
  - Random-page latency degrades toward `OFFSET` behaviour (R3).
  - Unindexed retrieval is indistinguishable from indexed retrieval (R4).
  - An unlimited fetch can exhaust memory or the timeout is not enforced (R5).
- A negative result is valuable (`PLAN.md` §19) and would force a redesign of the query-backed
  resolution path (e.g. mandatory hard limits, different cursor model).

## 10. Risks and limitations of the prototype

- **Single-node, single-partition.** No cross-partition fan-out, no bucketing query merge
  (ADR-007 §6.2) — the multi-bucket read path is deferred.
- **Keyset-only.** `OFFSET` is measured only for comparison, not offered.
- **Cooperative vs. hard timeouts.** If cancellation is cooperative, a timeout may not
  interrupt an in-progress scan immediately; this must be stated honestly (ADR-008 caveat).
- **Snapshot horizon.** A pinned cursor may be rejected once its `CommitTs` falls outside the
  snapshot horizon; the rejection policy is provisional (`query-execution.md` §8).
- **Planner heuristic only.** Index selection uses heuristics (QE-4); mis-estimation is possible
  and would be reported as a limitation, not hidden.
- Results are not extrapolated to 100M+ children (`PLAN.md` §12.2).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| First-page (100) latency p50/p95/p99 | pending | pending — prototype not yet implemented |
| Next-page latency (indexed) | pending | pending — prototype not yet implemented |
| Random-page latency (indexed) | pending | pending — prototype not yet implemented |
| Random-page latency (unindexed) | pending | pending — prototype not yet implemented |
| Latency vs. page index (flatness) | pending | pending — prototype not yet implemented |
| Peak memory per request (hot parent) | pending | pending — prototype not yet implemented |
| Rows scanned vs. rows returned | pending | pending — prototype not yet implemented |
| Indexed/unindexed cost ratio | pending | pending — prototype not yet implemented |
| Catalog definition size (bytes) | pending | pending — prototype not yet implemented |
| Timeout enforcement latency | pending | pending — prototype not yet implemented |
| Unlimited-fetch outcome (rejected/streamed) | pending | pending — prototype not yet implemented |
| Cursor consistency under concurrent mutation | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §5.3D, §11 Experiment 5, §12 (benchmarking), §14 (constraints), §16 (dev standards).
- `docs/plans/architecture/reduntdb-overview.md` — ADR-004, ADR-005, ADR-006, ADR-008.
- `docs/plans/architecture/query-execution.md` — QE-2 (query-backed fields), QE-3, QE-5, §7 scope.
- `docs/plans/architecture/projection-engine.md` §3D — `QUERY MIMIC` capabilities, on-demand resolution.
- `docs/plans/architecture/indexing.md` — `OrderedIndex`, composite prefix scans, canonical `IndexKey`.
- Winand, M. *Use The Index, Luke!* — keyset (seek) pagination vs `OFFSET`.
  https://use-the-index-luke.com/no-offset
- Graefe, G. *Query Evaluation Techniques for Large Databases.* ACM Computing Surveys 1993.
- MongoDB documentation — Query Plans and the Multi-Planner. https://www.mongodb.com/docs/manual/core/query-plans/
- Criterion.rs — statistics-driven benchmarking. https://github.com/bheisler/criterion.rs
