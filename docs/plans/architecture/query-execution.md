# ReduntDB — Query Execution

> Phase 0 architecture specification for ReduntDB. This document specifies the query
> execution layer: an execution model that does **not** rely on JOIN-heavy plans, built on
> scans, index selection, filtering, projection pruning, sorting, limits, and keyset
> pagination. It must remain consistent with the canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-004 indexing, ADR-005 transactions,
> ADR-006 projections, ADR-007 partitioning, ADR-008 concurrency) and with `PLAN.md` §5.3D,
> §7.2, §10.1, and §13. Where this document disagrees with the overview, the overview wins.

**Legend.** Statements are tagged to separate fact, belief, and position:

- `[Fact]` — grounded in the canonical overview, the `docs/inspirations/*` notes, or a named
  external source.
- `[Assumption]` — believed but not yet validated by a Phase 0 experiment.
- `[Recommendation]` — the design position this document takes.

Each decision block follows `PLAN.md` §13 and carries all nine required elements (problem,
candidates, advantages, disadvantages, performance implications, operational implications,
recommendation, confidence, final/provisional status).

---

## 1. Problem statement

`[Fact]` ReduntDB is flat-first: it does **not** depend on foreign keys, mandatory
normalization, or JOIN-heavy query plans as a foundation (canonical §1, `PLAN.md` §2.1).
It still provides SQL-like filtering, sorting, aggregation, and ordered access.

`[Fact]` Denormalized reads are served by **physical projections** (ADR-006) and by
**query-backed fields** (`QUERY MIMIC`), which store a compiled query definition rather than
embedded child records (`PLAN.md` §5.3D). Large child collections are never embedded.

The execution layer must therefore:

1. Compose reads from **scan + index selection + filter + projection pruning + sort + limit**.
2. Resolve query-backed fields into **indexed source-table queries** with pagination and
   limits.
3. Integrate with MVCC so reads are **snapshot-aware** (ADR-005).
4. Execute **locally per shard** (ADR-008) and defer cross-shard coordination.
5. `[Fact]` **Not** implement a complete SQL engine in Phase 0 (`PLAN.md` §14).

## 2. Decision QE-1 — Execution model without JOIN-heavy plans

- **Problem.** `[Fact]` Traditional relational execution leans on joins; ReduntDB must achieve
  efficient denormalized reads without treating joins as the foundation (`PLAN.md` §7.2:
  efficient execution "without depending on traditional JOIN-heavy query plans").
- **Candidates.**
  (a) A general join-centric executor (nested-loop / hash / merge joins as the default).
  (b) A **flat pipeline**: scan (or index seek) → filter → projection pruning → sort → limit,
  with denormalization pushed into physical projections and query-backed fields.
  (c) Application-side joins only.
- **Advantages.** (b) Matches "how applications actually access data" (canonical §1): most read
  patterns become a single-table indexed access, so the common case is a well-indexed scan, not
  a join. It composes cleanly with indexes (ADR-004) and MVCC snapshots (ADR-005). (a) reintroduces
  the relational machinery ReduntDB deliberately avoids. (c) gives up database-side efficiency.
- **Disadvantages.** (b) Genuine many-to-many questions must be expressed as query-backed
  sub-queries or maintained projections rather than ad-hoc joins — a deliberate constraint that
  must be documented (and echoes ScyllaDB's query-first stance, though ReduntDB keeps a real
  planner+indexes where ScyllaDB does not — `docs/inspirations/scylladb.md` §4).
- **Performance implications.** `[Assumption]` An indexed single-table access avoids join
  buffers and combinatorial blow-up; the dominant costs are index seek, qualifying-row count, and
  sort. Projection pruning reduces bytes decoded from the record (ADR-003 field-id array).
- **Operational implications.** Denormalized read models must be designed as projections; the
  catalog tracks lineage so a read knows which physical structure answers it (ADR-006).
- **Recommendation.** Adopt **(b)**. Support joins only where unavoidable (e.g. inside a
  query-backed field's source query) and never as the default plan.
- **Confidence.** High. `[Fact]` Directly follows canonical §1 and `PLAN.md` §7.2.
- **Status.** **Provisional** (Phase 0).

```
Flat execution pipeline (no join by default):

  [ Scan / Index Seek ] -> [ Filter ] -> [ Prune columns ] -> [ Sort ] -> [ Limit ]
        ^                      ^                                 ^            ^
   index selection       predicate pushdown                 sort key     keyset cursor
   (ADR-004/IDX-8)       to index prefix/range              may be index-ordered
```

`[Recommendation]` Where a sort key is a prefix of the chosen index, the sort step is elided
because the index already returns rows in order — the single most important read optimization.

## 3. Decision QE-2 — Query-backed fields (`QUERY MIMIC`) as indexed sub-queries

- **Problem.** `[Fact]` A parent record may have a large child collection (e.g. an order with
  millions of items). Embedding children or maintaining an explosive incremental join is
  forbidden (`PLAN.md` §5.3C/D; Materialize's join-amplification risk,
  `docs/inspirations/materialize.md` §9/§11).
- **Candidates.**
  (a) Embed child records in the parent projection.
  (b) Maintain a fully materialized joined read model.
  (c) Store a **compiled query definition** (`QUERY MIMIC FROM child WHERE child.parent = this.id`)
  and resolve it **on demand** into an indexed source-table query.
- **Advantages.** (c) Constant parent size regardless of fan-out; the compiled definition is
  catalog metadata, not data; resolution reuses the executor and indexes; it can support filters,
  sort, index selection, pagination, keyset cursors, limits, snapshot-aware reads, resource
  limits, and timeouts (`PLAN.md` §5.3D). (a) is the MongoDB anti-pattern (16 MB limit). (b)
  explodes maintenance cost on high-fan-out updates.
- **Disadvantages.** (c) Reads are computed on demand, so repeated access re-runs the query
  (mitigated by indexes and caching); the "field" is not an ordinary column, so the API must be
  honest that it is a sub-query (a dedicated query API is preferable to pretending it is a column).
- **Performance implications.** `[Assumption]` With the right index (e.g.
  `idx_order_items_order_id_id` on `order_items(order_id, id)`), first-page latency is one
  index seek; without it, latency degrades to a scan. `[Fact]` The query **must remain
  paginated**; an index does not make returning one million rows cheap (`PLAN.md` §5.3D).
- **Operational implications.** Must enforce per-query **timeouts** and **resource limits**
  (max rows, max bytes) so a pathological query cannot monopolize a shard (ADR-008 bounded work).
  Cursors (keyset) must be resumable and safe.
- **Recommendation.** Adopt **(c)**, and expose it through a **dedicated query API** rather than
  as an ordinary column.
- **Confidence.** Medium-High (design). `[Fact]` Design mandated by `PLAN.md` §5.3D; Exp.5
  validates the ≥1M-child dataset behavior.
- **Status.** **Provisional** (Phase 0).

### 3.1 Resolution and cursor model

```
Parent read:  order_flat WHERE order_id = '...'      -> one indexed point read

Child access: order_flat.all_items LIMIT 100         -> rewrite to:
   SELECT * FROM order_items
   WHERE order_id = <parent id>                       -- from the compiled definition
   ORDER BY (order_id, id)                            -- matches the index order
   [ keyset cursor: id > <last seen id> ]
   LIMIT 100
   [ timeout = T ] [ max_rows = N ] [ snapshot = CommitTs ]

Snapshot-aware: the cursor pins a CommitTs so successive pages are mutually consistent.
```

`[Recommendation]` Keyset (seek) pagination is the default: the cursor carries the last sort key
and the query adds a strict "greater than" predicate, avoiding `OFFSET`'s O(offset) rescan
(`docs/inspirations/*`: this is the standard keyset-pagination technique). Cursors are opaque,
short-lived, and version-tagged; a cursor over a stale `CommitTs` is either honored within the
snapshot horizon or rejected explicitly.

## 4. Decision QE-3 — Filtering, sorting, aggregation, and the role of indexes

- **Problem.** The executor must apply predicates, produce ordered output, and compute
  aggregates over flat records and projections, cheaply and predictably.
- **Candidates.**
  (a) Scan everything, filter in memory, sort with a blocking sort.
  (b) **Push predicates to index key prefixes/ranges**, obtain order from the index where
  possible, and aggregate in a streaming manner over the ordered scan.
  (c) Precompute results (materialized aggregates) — only where a projection defines them.
- **Advantages.** (b) Turns a predicate into an index range (fewer rows decoded), turns a
  sort into index order (no sort buffer), and lets aggregation consume rows in order
  (bounded state for group-by). `[Fact]` `OrderedIndex` (ADR-004) is what makes composite
  prefix filtering, ordered output, and range limits possible in one structure.
- **Disadvantages.** (b) Requires the planner to match predicates to index prefixes correctly;
  a non-index-ordered sort still needs a buffer. (c) is the projection engine's job and cannot be
  assumed for ad-hoc queries.
- **Performance implications.** `[Assumption]` Predicate pushdown and index-ordered output are
  typically the largest wins; aggregate state is bounded by group cardinality, and high-cardinality
  group-by is the classic memory risk.
- **Operational implications.** Aggregations must be bounded (spill or reject) to protect the
  shard; the planner must never silently pick a scan when an index prefix is available.
- **Recommendation.** Adopt **(b)** as the default; delegate **(c)** to physical projections
  (ADR-006) rather than to ad-hoc aggregation.
- **Confidence.** Medium-High. `[Fact]` Standard pushdown principles; `[Assumption]` the
  aggregate spill policy is unset (Phase 0).
- **Status.** **Provisional** (Phase 0).

| Operation | Preferred mechanism | Index role |
|-----------|---------------------|------------|
| Equality filter | Index seek (hash or ordered) | Directly satisfies a predicate |
| Range filter | Ordered index range scan | Restricts the scanned interval |
| Multi-field filter | Composite index prefix + residual filter | Leading components as range; rest filtered |
| Sort | Index order when sort key is an index prefix | Elides the sort step |
| Limit / pagination | Ordered scan + keyset bound + limit | Stops after enough rows |
| Aggregation (group-by) | Ordered scan; streaming aggregation | Order groups together, bound state |
| COUNT/sum via projection | Precomputed projection field (ADR-006) | Read the maintained value |

## 5. Decision QE-4 — Planner heuristics and plan caching

- **Problem.** Choosing an access path per query must be fast, reasonably accurate, and stable,
  without a heavyweight optimizer in Phase 0.
- **Candidates.**
  (a) Full cost-based optimizer from day one.
  (b) **Heuristic-first selection** (prefer equality index → covering → ordered range → scan,
  ordered by expected row reduction), backed by statistics where available, with a **plan cache**
  keyed by query shape.
  (c) Plan racing for ambiguous shapes.
- **Advantages.** (b) Is simple, predictable, and adequate at Phase 0 scale; gives a clear
  upgrade path to full costing (ADR-004/IDX-8). The plan cache avoids re-planning hot shapes.
  (c) counters heuristic misestimation at the cost of trial latency.
- **Disadvantages.** (b) Heuristics ignore data distribution (correlation, skew) and can
  mis-plan; a stale cache can serve a bad plan after data shifts. (c) adds latency per novel shape.
- **Performance implications.** `[Assumption]` Planning cost is negligible relative to execution
  for the targeted workload; cache hits remove it entirely. Mis-estimates are the primary risk
  (Leis et al. 2015 — optimizer accuracy is the real problem).
- **Operational implications.** The plan cache must **invalidate** on schema/index/statistics
  change; the system should expose chosen plans for debugging. `[Recommendation]` Statistics
  collection runs as background work (IDX-8), not on the query path.
- **Recommendation.** Adopt **(b)** first, with **(c)** reserved as a tie-breaker; converge on
  costing as statistics mature.
- **Confidence.** Medium. `[Fact]` Heuristic planners are proven at small scale; `[Assumption]`
  adequacy beyond Phase 0 scale is unmeasured.
- **Status.** **Provisional** (Phase 0).

### 5.1 Heuristic selection order (evidence-graded, highest first)

1. Covering index that satisfies filter + output columns.
2. Equality index (`HashIndex` or ordered) matching the predicate.
3. Composite index whose leading components match equality predicates; add range next.
4. Ordered index for range/prefix scans **and** for the requested sort order.
5. Index intersection across multiple candidates (IDX-8).
6. Full scan (last resort; required for projections with no matching index).

## 6. Decision QE-5 — Shard-per-core execution interaction (ADR-008)

- **Problem.** Execution must exploit many cores without shared-state contention, and must not
  put coordination on the ordinary read path.
- **Candidates.**
  (a) A shared, lock-coordinated execution pool over all data.
  (b) **Local, synchronous execution per shard**: a query runs on the shard owning the target
  partition(s) using that shard's cache and indexes; async only for I/O and (later) cross-shard
  coordination; bounded queues between shards.
- **Advantages.** (b) Matches the ScyllaDB-derived model (ADR-008): one shard per core, no shared
  mutable state on the hot path, cache and NUMA locality preserved, natural backpressure via
  bounded queues (`docs/inspirations/scylladb.md` §6). Local reads never touch another core's memory.
- **Disadvantages.** (b) A query spanning shards must aggregate partial results and merge them,
  which cannot be synchronous-local and is therefore deferred. Long-running work on a shard can
  block that core (ScyllaDB's cooperative-scheduling caveat).
- **Performance implications.** `[Assumption]` Scaling is near-linear with cores for
  single-shard queries; cross-shard queries add a coordination round and a merge, and are the
  explicit cost of scalability.
- **Operational implications.** Bounded per-shard queues, batch processing, and query timeouts
  protect each core; cross-shard execution is explicit and measured, never implicit.
- **Recommendation.** Adopt **(b)**. Phase 0 executes **only** locally (single-shard / single-node);
  implement cross-shard coordination later, behind the same executor interface.
- **Confidence.** High. `[Fact]` Mandated by ADR-008; `[Assumption]` cross-shard merge is future work.
- **Status.** **Provisional** (Phase 0).

```
Single-shard query (Phase 0):        Cross-shard query (deferred):

  client -> shard S (owner)            client -> coordinator
             |  local scan/seek                    |  dispatch to shards S1..Sn
             |  local filter/sort/limit            |  local partial results
             v  -> result                          v  merge/sort/limit -> result
  async only for I/O                   async for network + coordination; bounded queues
```

## 7. Decision QE-6 — Phase 0 scope vs deferred

- **Problem.** `PLAN.md` §14 forbids building a complete SQL engine in Phase 0; the team must be
  explicit about what executes and what does not.
- **Candidates.** (a) Attempt a full SQL engine. (b) Deliver the **flat execution kernel** and mark
  the rest deferred.
- **Advantages.** (b) Focuses on the highest-risk read paths (indexed flat access, query-backed
  fields, pagination) and keeps the SQL surface a thin layer over the kernel.
- **Disadvantages.** (b) Users get a limited query surface in Phase 0 — an explicit, documented
  limitation, not a silent gap.
- **Performance implications.** The kernel is exercised by the projection/query experiments
  (Exp.4/Exp.5), so performance work targets real paths.
- **Operational implications.** Unsupported SQL must **fail loudly** with a clear "not in Phase 0"
  error, never silently return wrong or partial results.
- **Recommendation.** Adopt **(b)** with the split below.
- **Confidence.** High. `[Fact]` Matches `PLAN.md` §14 and the definition of Phase 0 success (§18.8).
- **Status.** **Provisional** (Phase 0).

| Capability | Phase 0 | Deferred |
|------------|---------|----------|
| Point read by id / indexed equality | **Yes** | — |
| Range / prefix scan (ordered index) | **Yes** | — |
| Filter (predicate pushdown) | **Yes** | Complex predicate algebra |
| Projection pruning (column subset) | **Yes** | — |
| Sort + limit + keyset pagination | **Yes** | — |
| Aggregation (streaming group-by/sum/count) | **Yes (bounded)** | Advanced/analytic aggregates |
| Query-backed fields (`QUERY MIMIC`) resolution | **Yes (Exp.5)** | — |
| Snapshot-aware reads | **Yes** | Multi-node snapshots |
| **Full SQL engine** (JOINs, subqueries, window fns, full DDL) | **No** | Phase 1+ |
| Cross-shard query execution | **No** | Later phase |
| Query optimizer (full cost model) | **Heuristic only** | Cost-based |

## 8. Open questions (provisional items)

- `[Assumption]` Aggregate spill/abort policy under high group cardinality (Phase 0).
- `[Assumption]` Cursor lifetime, snapshot-horizon interaction, and cancellation semantics (Exp.5).
- `[Assumption]` Plan-cache key normalization rules and invalidation triggers (QE-4).
- `[Assumption]` Whether projection reads and source reads share one executor interface or two
  (the overview says projections share the same storage primitives).

## 9. References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` (ADR-004..008; canonical).
- ReduntDB `docs/plans/architecture/indexing.md` (index selection inputs; projection lineage).
- ReduntDB `docs/plans/architecture/transaction-model.md` (snapshot-aware reads; projection modes).
- ReduntDB `docs/inspirations/materialize.md` (§4 arrangements/indexes; §9 join amplification).
- ReduntDB `docs/inspirations/scylladb.md` (§6 shard-per-core; §11 cooperative-scheduling caveat).
- ReduntDB `docs/inspirations/mongodb.md` (§4 query plans / multi-planner; §8 aggregation pipelines).
- ReduntDB `docs/inspirations/tikv.md` (§7 coprocessor pushdown; §11 no central TSO in write path).
- Graefe, G. *Query Evaluation Techniques for Large Databases.* ACM Computing Surveys 1993.
- Selinger, P. et al. *Access Path Selection in a Relational Database Management System.* SIGMOD 1979.
- Leis, V. et al. *How Good Are Query Optimizers, Really?* VLDB 2015.
  https://www.vldb.org/pvldb/vol9/p204-leis.pdf
- Neumann, T. *Efficiently Compiling Efficient Query Plans for Modern Hardware.* VLDB 2011.
- Winand, M. *Use The Index, Luke!* — keyset (seek) pagination vs `OFFSET`.
  https://use-the-index-luke.com/no-offset
- MongoDB documentation — Query Plans and the Multi-Planner. https://www.mongodb.com/docs/manual/core/query-plans/
- Materialize documentation. https://materialize.com/docs/
- ScyllaDB — *Shard-per-Core Architecture.* https://www.scylladb.com/product/technology/shard-per-core-architecture/
