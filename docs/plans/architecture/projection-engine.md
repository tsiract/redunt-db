# ReduntDB Projection Engine (ADR-006)

> Scope: Phase 0 architecture specification for the **projection engine**, ReduntDB's
> defining feature. This document must stay consistent with the canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008). Where it disagrees, the
> overview wins and the disagreement must be raised as a change request.
>
> Primary inputs: `PLAN.md` §5 (Projections), §13 (research questions 11–20); ADR-006;
> [`materialize.md`](../../inspirations/materialize.md) (incremental view maintenance —
> the canonical reference for this subsystem).
>
> Status: Phase 0 — documentation. **Provisional** unless a sub-decision is marked *Final*.

---

## 1. Definition and positioning

A **projection** in ReduntDB is a **physical, persistent, independently indexed,
automatically maintained read model**. It is *not* a virtual view: it stores real
materialized bytes, has its own schema version, its own indexes (ADR-004), and its own
partition placement (ADR-007). A projection combines selected fields from one or more
source tables into a flattened structure optimized for a specific read pattern.

**Fact.** Source records remain **authoritative**. A projection stores *copied, derived, or
aggregated* values for efficient reads; it never becomes the source of truth for a field
that originates elsewhere. Repair of a corrupted or stale projection is always possible by
re-deriving from source.

**Fact.** `REFERENCES` in a projection definition means **source-field materialization
mapping** — "copy the value of this source field into this projection column, resolved via
this join path." It is **not** a foreign key, **not** a pointer, and creates **no enforced
referential integrity**. The projection physically stores the copied value. This mirrors
`PLAN.md` §5.1.

### 1.1 Canonical example (`PLAN.md` §5.1)

```sql
-- Sources (authoritative)
CREATE TABLE users (
    id UUID PRIMARY KEY,
    name VARCHAR(150),
    email VARCHAR(255)
);
CREATE TABLE orders (
    id UUID PRIMARY KEY,
    user_id UUID,
    status VARCHAR(30),
    total DECIMAL(12,2)
);
CREATE TABLE order_items (
    id UUID PRIMARY KEY,
    order_id UUID,
    product_name VARCHAR(150),
    quantity INTEGER,
    price DECIMAL(12,2)
);

-- Projection (derived read model)
CREATE PROJECTION order_flat (
    order_id UUID PRIMARY KEY,
    customer_name VARCHAR(150)
        REFERENCES users.name
        VIA orders.user_id = users.id,
    customer_email VARCHAR(255)
        REFERENCES users.email
        VIA orders.user_id = users.id,
    status VARCHAR(30)
        REFERENCES orders.status,
    total DECIMAL(12,2)
        REFERENCES orders.total
);
```

`REFERENCES` = source-field mapping and materialization. `VIA` = the resolution path used
during backfill and fan-out detection, **not** a stored pointer. An application reading
`order_flat` performs no joins.

---

## 2. Column lineage (`PLAN.md` §5.2)

Every projection column has a **defined origin** recorded in the catalog. Lineage is the
declarative equivalent of Materialize's operator/dataflow dependency graph: it is the
structure that lets a single change touch only dependent outputs
(see `../../inspirations/materialize.md` §10).

### 2.1 Lineage diagram

```
users.name
    |
    +----> order_flat.customer_name
    |
    +----> customer_order_flat.customer_name
    |
    +----> user_activity_flat.user_name
```

These are **physically separate values** but **logically originate from one authoritative
source**. When `users.name` changes, the database must know — from lineage alone — that
three projection columns are affected, and update them without developer effort.

### 2.2 Catalog lineage entry (per destination column)

| Field | Meaning | Example |
|-------|---------|---------|
| `source_table` | Authoritative table | `users` |
| `source_column` | Authoritative column | `name` |
| `projection` | Destination projection object | `order_flat` |
| `destination_column` | Projection column | `customer_name` |
| `dependency_relationship` | Map / compute / lookup / mimic | `materialized` |
| `transformation` | Identity, expression, or aggregate def | `IDENTITY` |
| `schema_version` | Source + projection schema versions | `users@v3 -> order_flat@v2` |
| `sync_state` | Lineage sync status | `current` / `rebuilding` / `stale` |

**Recommendation.** The lineage catalog is a first-class, queryable system table. It is the
single index used by the dependency registry (§4.2) to answer "which projections and which
columns does this source `(table, column)` affect?"

---

## 3. Projection field categories (`PLAN.md` §5.3)

| Category | Declaration | Maintenance | State cost |
|----------|-------------|-------------|------------|
| **A. Materialized source field** | `col T REFERENCES src.col` | copy delta on source change | one value per projection row |
| **B. Computed field** | `col T COMPUTED AGG(...)` | **incremental** aggregate | per-key aggregate accumulator |
| **C. Bounded JSON field** | `col JSON(n)` | copy/replace within byte ceiling | bounded bytes per row |
| **D. Query-backed field** | `col QUERY MIMIC FROM child WHERE ...` | **none — resolved on demand** | compiled query definition only |

### A. Materialized source fields

Copy the source value into the projection; on a source change, propagate a delta only to
the affected projection column(s). No recomputation.

### B. Computed fields (incremental aggregation)

```sql
item_count BIGINT  COMPUTED COUNT(order_items.id)
subtotal   DECIMAL(12,2) COMPUTED SUM(order_items.quantity * order_items.price)
```

**Recommendation (implements `PLAN.md` §5.3B "do not recompute entire collections").**
Maintain a per-key **incremental aggregate accumulator** (à la Materialize `reduce`): a
change to one child updates only the affected group. `COUNT`/`SUM`/`MIN`/`MAX` are
incrementally maintainable; `AVG` is maintained from `(sum, count)`. **Assumption.**
Non-decomposable or order-dependent aggregates (e.g. exact median) are out of scope for
continuously-maintained fields and should be modelled as query-backed fields (§3D) or
DEFERRED.

### C. Bounded JSON fields

`metadata JSON(16KB)` — a **byte ceiling** is mandatory. Bounded arrays must declare both a
maximum element count and a byte limit. Unbounded collections must never be embedded
(`PLAN.md` §14).

### D. Query-backed fields (`QUERY MIMIC`)

```sql
all_items QUERY MIMIC FROM order_items
    WHERE order_items.order_id = order_flat.order_id
```

This stores a **compiled query definition in catalog metadata** — never millions of records,
never an array of pointers. Resolution is **on demand** and must support:

| Capability | Requirement |
|------------|-------------|
| Filters | predicate pushdown into the source index |
| Sorting | ordered index (ADR-004) or explicit sort |
| Index selection | planner chooses `idx_order_items_order_id_id` |
| Pagination | mandatory — never "return one million rows" |
| Keyset cursors | stable cursor by `(order_id, id)` |
| Limits | explicit `LIMIT`/`FETCH` |
| Snapshot-aware reads | resolve at a read timestamp |
| Resource limits | memory/row ceilings enforced |
| Query timeouts | hard deadline, cancellation |

**Recommendation.** Implement query-backed fields as a **dedicated query API** exposed as a
member accessor (`order_flat.all_items`), not as a pretend column. This is ReduntDB's
deliberate answer to Materialize's incremental-join blow-up risk (`../../inspirations/materialize.md`
§11): large collections are computed on demand instead of maintained.

---

## 4. Maintenance pipeline (`PLAN.md` §5.4)

### 4.1 Pipeline

```
Source record update
        |
        v
Transactional WAL / commit log
        |
        v
Change event
        |
        v
Dependency registry          <- lineage catalog (§2)
        |
        v
Affected projection resolver <- which projections? which records?
        |
        v
Incremental projection planner <- minimal delta plan per field type
        |
        v
Projection update
        |
        v
Projection indexes updated
```

### 4.2 Stage responsibilities

1. **Change event** — affected `(table, column)`, record id(s), old/new values, `CommitTs`.
2. **Dependency registry** — `(table, column)` → dependent projection columns (lineage).
3. **Affected projection resolver** — source id(s) → affected projection record(s); may
   enumerate many keys for fan-out.
4. **Incremental planner** — minimal per-field plan (copy / aggregate delta / no-op).
5. **Projection + index update** — apply the write; maintain indexes independently (ADR-004).

### 4.3 Requirements (each must be independently testable — Experiment 4)

| # | Requirement | Design note |
|---|-------------|-------------|
| 1 | Detect affected source fields | diff old/new record vs. lineage-registered columns |
| 2 | Identify dependent projections | dependency registry lookup |
| 3 | Identify affected projection records | `VIA` path → projection PK(s) |
| 4 | Update only affected logical fields | per-column plan; do not rewrite untouched columns |
| 5 | Support incremental aggregates | accumulator updates for COUNT/SUM/etc. |
| 6 | Handle deletes and tombstones | tombstone propagates as retraction `(-1)` |
| 7 | Handle updates during backfill | dual-stream: backfill snapshot + live change log |
| 8 | Recover after process crashes | resume from last applied source commit (checkpoint) |
| 9 | Retries and idempotency | idempotency key = `(projection_id, record_id, CommitTs, field)` |
| 10 | Prevent lost updates | ordered, checkpointed application; no gap skipping |
| 11 | Handle high-fan-out changes | see §10 |
| 12 | Support projection rebuilds | see §9 |
| 13 | Monitor synchronization lag | see §5.3 |

### 4.4 Critical caveat — physical rewrite vs. logical work

**Fact.** An LSM-based storage engine may **physically write a new record version even when
only one logical field changed**. ReduntDB's goal is therefore *not* "update bytes in place"
— it is **avoiding unnecessary computation and unnecessary index maintenance**. A one-column
change must not trigger re-derivation of unaffected columns, unrelated projection records, or
full-collection aggregates (`PLAN.md` §5.4).

---

## 5. Synchronization modes (`PLAN.md` §5.5)

### 5.1 Mode table

| Mode | When projection updates | Guarantee | Cost |
|------|-------------------------|-----------|------|
| `SYNC ATOMIC` | same transaction boundary as source | readers never see source without projection; **no lag** for this projection | write path includes projection maintenance; higher write latency; cross-partition cost if not colocated |
| `SYNC ASYNC` | durable background worker after source commit | every committed source change is eventually applied in per-projection commit order; lag allowed and **exposed** | bounded queue + worker; lag possible; needs retries/idempotency |
| `SYNC DEFERRED` | on schedule / batch / explicit maintenance | updates accumulated, applied as a defined batch; freshness only after the batch | lowest write overhead; largest, explicitly-bounded staleness |

### 5.2 Atomic failure semantics

**Recommendation.** In `SYNC ATOMIC`, if the projection update cannot be applied, the
**source transaction aborts**. Atomicity means "source and projection commit together or not
at all" — never "source commits and projection silently drifts."

### 5.3 Lag metadata (mandatory, always exposed)

**Recommendation (implements `PLAN.md` §5.5 "never silently claim current").** The database
must **never** report a projection as current when it is stale. Expose, per projection:

| Metadata | Meaning |
|----------|---------|
| `last_applied_source_commit` | `CommitTs` of the last source transaction incorporated |
| `projection_version` | monotonic version of projection state |
| `last_successful_sync` | timestamp + commit of the last successful sync |
| `pending_changes` | count of change events not yet applied |
| `sync_lag` | distance behind (pending count and/or commit-ts delta) |
| `failed_update_count` | terminal failures requiring operator attention |

---

## 6. Read-your-writes and consistency for projections

**Recommendation.** A session that wrote to a source and then reads a `SYNC ASYNC`/`DEFERRED`
projection can request **read-your-writes** by one of:

1. A **staleness token** (`>= last_applied_source_commit`) the read blocks on until satisfied,
   bounded by a timeout; or
2. **Source-routed read** — the resolver serves the request from authoritative sources when
   the session holds unapplied writes.

`SYNC ATOMIC` needs no special handling (no lag). Bounded staleness is always **explicit and
inspectable**, never silent (cf. Materialize `AS OF` / frontier, `../../inspirations/materialize.md`
§8).

---

## 7. Backfill coexisting with live writes

**Recommendation.** A projection is built in explicit states:

```
BUILDING -> CATCHING_UP -> ONLINE      (and: REBUILDING, FAILED, PAUSED)
```

1. Snapshot source at `CommitTs T0`; backfill while consuming the change log from `T0`.
2. Apply deltas idempotently; on reaching the snapshot frontier, flip to `ONLINE`.

Reads during `BUILDING`/`CATCHING_UP` either observe the documented lag or are rejected with
an explicit state — never served as if current.

---

## 8. Projection schema changes

**Recommendation.** Each projection carries a `schema_version`; each lineage entry records
the source/projection schema versions it was derived under.

- **Additive column** — backfill the new column, then stream; no full rebuild.
- **Type / semantic change** — requires a safe rebuild (§9).
- **Remove column / change lineage** — catalog migration, then rebuild if physical layout
  changes.

---

## 9. Safe rebuilds

**Recommendation (blue/green).** Never rebuild in place:

1. Materialize a **new physical projection** under a version-suffixed identity.
2. Backfill + stream (as in §7) until caught up and verified.
3. Atomically flip the catalog pointer (guarded by an ownership epoch, ADR-007).
4. Retain the old projection until the swap is durably committed, then GC it.

---

## 10. High-fan-out handling

**Fact.** A single source change may touch an unbounded number of projection records (a user
with millions of orders). Blind fan-out is the ReduntDB analogue of Materialize's
incremental-join blow-up (`../../inspirations/materialize.md` §9).

**Recommendation.**

1. Prefer **colocation** (ADR-007) so that most fan-out stays within one partition.
2. For genuinely unbounded child collections, use **query-backed fields** (§3D) — do not
   materialize.
3. For unavoidable large fan-out, apply **bounded, back-pressured** batches and expose the
   fan-out work as lag (§5.3); never block ordinary writes on it.
4. **Deferred** mode is the escape hatch when continuous fan-out maintenance is too costly.

---

## 11. Do projections have their own partition strategy? (`PLAN.md` §13 Q19)

**Recommendation (Final for Phase 1).** By default a projection **inherits the logical
partition key of its anchor source record**, so that a projection row and its source row(s)
are **colocated** and maintenance is a local operation (ADR-005, ADR-007). A projection
**may** declare its own partition key when its dominant read pattern differs from the source
— this is an explicit, documented trade-off that converts some maintenance into cross-
partition work. Projections are stored with the same storage primitives as ordinary records
(ADR-001); the storage engine does not need to know a record is a projection (`PLAN.md` §9.1).

---

## 12. Decision records

Required fields per record: problem, candidates, advantages, disadvantages, performance, operational implications, recommendation, confidence, status (columns below).

| ID | Decision | Candidates | Advantages | Disadvantages | Performance | Operational | Recommendation | Confidence | Status |
|----|----------|-----------|------------|---------------|-------------|-------------|----------------|-----------|--------|
| DR-006.1 | Materialized, not virtual, projections | virtual view; cached view; persistent physical | independent indexes; predictable reads; defining feature | staleness; storage cost; maintenance | O(1) indexed reads vs. join cost | lag monitoring; rebuild tooling; lineage catalog | adopt persistent physical | High | Provisional |
| DR-006.2 | Incremental (delta) maintenance, not full recompute | full recompute; delta propagation | cost ∝ change, not dataset | retained state; dependency graph; aggregate correctness | cheap small-delta updates; state memory cost | back-pressure; idempotency; crash recovery; rebuilds | adopt delta with per-field-type operators | High | Provisional |
| DR-006.3 | Modes SYNC ATOMIC / ASYNC / DEFERRED | always atomic; always async; configurable | per-projection write-latency/freshness choice | more states and metadata to test | ATOMIC raises write cost; DEFERRED minimizes | lag metadata mandatory; staleness never silent | adopt configurable three-mode | High | Provisional |
| DR-006.4 | Query-backed fields resolved on demand | embed/array; maintained join; compiled query | bounded storage; no join blow-up; source-fresh | read cost on access; not a real column | zero maintenance; per-access indexed query cost | expose as dedicated query API | adopt on-demand compiled query | High | Provisional |

---

## 13. Facts, assumptions, recommendations

- **Facts.** Sources are authoritative; `REFERENCES` materializes values and is not a FK;
  an LSM may rewrite bytes for a one-field change; lag metadata must be exposed; the database
  must never silently claim a projection is current.
- **Assumptions.** Continuously-maintained aggregates are limited to incrementally
  decomposable functions; Phase 1 validates only the field categories in §3.
- **Recommendations.** Physical projections; delta-based maintenance; three sync modes;
  on-demand query-backed fields; colocation by default; blue/green rebuilds.

## References

- `PLAN.md` §5, §13 (Q11–Q20), §14.
- [`reduntdb-overview.md`](./reduntdb-overview.md) — ADR-001, ADR-004, ADR-005, ADR-006, ADR-007.
- [`materialize.md`](../../inspirations/materialize.md) — incremental view maintenance.
- McSherry et al., *Differential Dataflow*, CIDR 2013 —
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Gupta & Mumick, *Maintenance of Materialized Views: Problems, Techniques, and
  Applications*, IEEE Data Eng. Bull. 1995 —
  https://www.cs.umd.edu/~nick/p/Fast_Enough/mumick.pdf
- Materialize documentation — https://materialize.com/docs/
