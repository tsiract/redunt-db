# ADR-006: Projection Engine

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-006 |
| Title | Projection engine — declarative physical projections with incremental maintenance |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-004 (indexing), ADR-005 (transactions), ADR-007 (partitioning), ADR-008 (concurrency) |
| Supersedes | — |

## Context / Problem

The projection engine is ReduntDB's **defining feature**. Applications need denormalized,
pre-computed read models that are maintained automatically and incrementally, so that a small
source change does **not** trigger a full recomputation — while remaining honest about
freshness. A projection must therefore be a **physical, persistent, independently indexed,
automatically maintained read model**, not a virtual view; and the database must never report a
projection as current when it is stale (`PLAN.md` §5, §13 Q11–Q20).

The central question (borrowed from Materialize): *how do you avoid recomputing an entire
dataset when only a small part changes?*

## Decision

1. **Declarative, first-class physical projections.** A projection stores real materialized
   bytes, has its own schema version, its own indexes (ADR-004), and its own partition
   placement. Source records remain authoritative.
2. **`REFERENCES src.col` means source-field materialization** — "copy the value via this join
   path." It is **not** a foreign key, **not** a pointer, and enforces **no referential
   integrity**. `VIA` is the resolution path used for backfill/fan-out, not a stored pointer.
3. **Column lineage** recorded per destination column in a first-class, queryable catalog.
4. **Four field categories**: materialized source field, computed incremental aggregate,
   bounded JSON field, and query-backed `QUERY MIMIC` field that stores a **compiled query
   definition** (not embedded records) and resolves on demand.
5. A **change-event-driven incremental maintenance pipeline**.
6. **Sync modes** `SYNC ATOMIC` / `SYNC ASYNC` / `SYNC DEFERRED`, each with a documented
   guarantee and always-exposed **lag metadata** — never a silent freshness claim.

```sql
CREATE PROJECTION order_flat (
    order_id       UUID PRIMARY KEY,
    customer_name  VARCHAR(150) REFERENCES users.name  VIA orders.user_id = users.id,
    status         VARCHAR(30)  REFERENCES orders.status,
    item_count     BIGINT       COMPUTED COUNT(order_items.id),
    all_items      QUERY MIMIC FROM order_items WHERE order_items.order_id = order_flat.order_id
);
```

### Projection field categories (`PLAN.md` §5.3)

| Category | Declaration | Maintenance | State cost |
|----------|-------------|-------------|------------|
| **A. Materialized** | `col T REFERENCES src.col` | copy delta on source change | one value per row |
| **B. Computed** | `col T COMPUTED AGG(...)` | **incremental** aggregate | per-key accumulator |
| **C. Bounded JSON** | `col JSON(n)` | copy/replace within byte ceiling | bounded bytes per row |
| **D. Query-backed** | `col QUERY MIMIC FROM child WHERE ...` | **none — resolved on demand** | compiled query definition only |

### Maintenance pipeline (`PLAN.md` §5.4)

```
Source record update
        |  v
Transactional WAL / commit log
        |  v
Change event  (affected (table,column), record id(s), old/new, CommitTs)
        |  v
Dependency registry                       <- column lineage catalog
        |  v
Affected projection resolver              <- which projections? which records?
        |  v
Incremental projection planner            <- minimal delta plan per field type
        |  v
Projection update  ->  Projection indexes updated
```

An LSM substrate may physically rewrite bytes even when one logical field changed; the goal is
therefore **not** "update bytes in place" but avoiding unnecessary **computation** and
unnecessary **index maintenance**.

## Candidate Approaches Considered

| Dimension | Candidates | Chosen |
|-----------|-----------|--------|
| View nature | (a) virtual view; (b) query-cache; (c) persistent physical projection | **(c)** |
| Maintenance | (a) full recompute per change; (b) delta / incremental propagation | **(b)** |
| Large child sets | (a) embed/array in the row; (b) maintained join; (c) on-demand compiled query (`QUERY MIMIC`) | **(c)** |
| Freshness | (a) always atomic; (b) always async; (c) configurable `SYNC` modes | **(c)** |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **Physical (c)** | Independent indexes; predictable O(1) indexed reads with no read-time join — the defining feature | Staleness; extra storage; maintenance + rebuild tooling |
| **Incremental (b)** | Cost ∝ change, not dataset; only affected columns/records touched | Retained state; a dependency graph to maintain; aggregate correctness + idempotency burden |
| **Query-backed (c)** | Bounded storage; avoids incremental-join blow-up; reads source-fresh | Per-access query cost; a dedicated query API, not a real column |
| **Configurable sync (c)** | Per-projection write-latency vs freshness choice | More states/metadata to test; must never silently drift |
| Full recompute (a) | Simple; trivially correct | O(dataset) per change — rejected |
| Always-atomic (a, sync) | No lag | Destroys write throughput (`PLAN.md` §6.2) — rejected as a global default |

## Performance Implications

- Reads of materialized/computed fields are O(1) indexed lookups; there are no read-time joins.
- `SYNC ATOMIC` raises write latency (projection maintenance is inside the transaction) and may
  incur cross-partition cost if not colocated; `SYNC ASYNC`/`DEFERRED` remove maintenance from
  the write path but introduce lag.
- Incremental aggregates update only the affected group; deletion retracts with weight `-1`
  (delta semantics). Query-backed fields cost nothing to maintain but pay per access.
- High fan-out (e.g. a user with millions of orders) must be bounded and back-pressured, or
  avoided via query-backed fields / DEFERRED mode.
- No throughput numbers are claimed; they are a Phase 0 §12 benchmark deliverable.

## Operational Implications

- A mandatory **lag-metadata** surface per projection: `last_applied_source_commit`,
  `projection_version`, `last_successful_sync`, `pending_changes`, `sync_lag`,
  `failed_update_count` (`PLAN.md` §5.5).
- Backfill runs in explicit states `BUILDING -> CATCHING_UP -> ONLINE` (plus `REBUILDING`,
  `FAILED`, `PAUSED`); reads during build observe documented lag or are rejected — never served
  as current.
- Schema changes: additive columns backfill+stream; type/semantic changes require a safe
  **blue/green rebuild** (build new, verify, atomically flip the catalog pointer under an
  ownership epoch, then GC the old).
- Failed updates are retried idempotently; idempotency key
  `(projection_id, record_id, CommitTs, field)`; a crash resumes from the last applied source
  commit (recovery by reconstitution).

## Recommendation and Rationale

Adopt persistent physical projections; **delta-based incremental maintenance** with
per-field-type operators; the **three sync modes**; **on-demand query-backed fields**;
**colocation by default** (a projection inherits its anchor source's logical partition key so
maintenance stays local — ADR-007); and **blue/green rebuilds**. Rationale: this realizes
ReduntDB's defining feature and mirrors Materialize's incremental view maintenance while
deliberately rejecting wholesale adoption of a general dataflow runtime, and it avoids
incremental-join blow-up by design via `QUERY MIMIC`. Accepted trade-offs: retained
maintenance state, a lineage/dependency catalog to operate, and an explicit freshness contract
to monitor.

## Confidence Level

**High** for the core decisions (physical projections, delta maintenance, three sync modes,
on-demand query-backed fields, colocation, blue/green rebuilds) — grounded in ADR-006 and the
canonical overview, with Materialize as a mature reference and Gupta & Mumick for classical
maintenance theory. The main **assumption** is that continuously-maintained aggregates are
limited to incrementally decomposable functions (`COUNT`/`SUM`/`MIN`/`MAX`, `AVG` from
`(sum,count)`); non-decomposable aggregates are modelled as query-backed or DEFERRED. This is
validated by Exp.4.

## Evidence and References

- `docs/plans/architecture/projection-engine.md` — the decision-support doc for this ADR.
- `docs/plans/architecture/reduntdb-overview.md` §3.3 (ADR-006) — canonical decision.
- `docs/inspirations/materialize.md` — incremental view maintenance; delta/arrangement/frontier
  model and the "never claim fresher than the frontier" rule.
- `PLAN.md` §5, §13 (Q11–Q20), §14 (constraints).
- All performance statements here are **structural expectations, not measurements**.

## Finality and Revisit Triggers

**Provisional (Phase 0).** One sub-decision is **Final for Phase 1**: the default projection
partition strategy (inherit the anchor source's logical partition key). Revisit when any of:

- Exp.4 results on incremental maintenance, fan-out, and lag change the design.
- A target workload needs non-decomposable maintained aggregates (e.g. exact median).
- A need arises for stronger-than-eventual guarantees that would change sync-mode semantics.
- Colocation causes unbounded projection-row growth, pushing more fields to query-backed.
- No benchmark may be quoted as fact until reproduced per `docs/plans/benchmarks/*`.

## Consequences

**Positive:** fast, join-free denormalized reads; a single update touches only dependent
outputs; an explicit, inspectable freshness contract; large child sets handled without
materialization.

**Negative:** retained maintenance state and a dependency/lineage catalog to operate; lag and
failure surfaces operators must monitor; rebuild tooling required; aggregates limited to
decomposable functions.

## Research re-validation (2026-12-17)

A competitive re-validation
(`docs/plans/reports/phase0-proposal-challenges.md` Q11, recommendation **REC-9**) challenged the
design's central promise — that the database **never reports a projection as current while it is
stale** (`PLAN.md` §5.5; §Decision 6). Materialize's "never claim fresher than the frontier" rule
and the general freshness-vs-latency trade-off were the reference points. The re-validation
found the M4 engine's *mechanism* (a durable watermark as the idempotency key, one committed
change per maintenance commit, atomic watermark advance) sound, but noted that the "never
current while stale" property was **not itself under test** — an untested guarantee is a claim,
not a property.

**Outcome — REC-9 adopted (code-only, implemented).** A test
`never_reported_current_while_stale` in `crates/redunt-projection/src/engine.rs` now asserts the
invariant directly: after a build, a source write that has not yet been maintained leaves
`pending_changes > 0`, the new row is **absent** from the projection, and `lag.last_applied_source_commit`
is unchanged; only after `maintain` does `pending_changes` return to `0` and the applied commit
advance to (and past) the new write. This makes Decision 6 and the lag-metadata surface
(§Operational Implications) verifiable rather than assumed.

Two further correctness facts were established during the same re-validation and are covered by
the M4 test harness in `engine.rs`:

- **Commit-ordered, idempotent application.** Re-running `maintain` at or below the watermark
  re-applies nothing (`state_guards_and_idempotent_re_maintenance`).
- **Incremental aggregate correctness across Child-side edits.** Per-field aggregate deltas
  (`COUNT`/`SUM`/`MIN`/`MAX`) are accumulated for the whole affected group and persisted in a
  single row rewrite, so a multi-aggregate child change cannot clobber an earlier field's update
  (`aggregate_projection_maintains_count_sum_min_max`).

No design decision changed; REC-9 **strengthens** the existing freshness contract with a
regression test. The benchmark recommendations (fan-out / lag, REC-4/REC-5) remain open
experiments per §Revisit Triggers.

## References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` §3.3 (ADR-006, canonical).
- ReduntDB `docs/plans/architecture/projection-engine.md`; `docs/inspirations/materialize.md`.
- McSherry, Murray, Isaacs, Isard. *Differential Dataflow.* CIDR 2013.
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Murray, McSherry, Isaacs, Isard. *Naiad: A Timely Dataflow System.* SOSP 2013.
  https://dl.acm.org/doi/10.1145/2517349.2522738
- Gupta, A., Mumick, I. S. *Maintenance of Materialized Views: Problems, Techniques, and
  Applications.* IEEE Data Eng. Bull. 1995. https://www.cs.umd.edu/~nick/p/Fast_Enough/mumick.pdf
- Materialize documentation. https://materialize.com/docs/
