# Phase 0 — Proposal Challenges: Adversarial Review of ReduntDB's Architectural Proposals

> **Status:** Phase 0 companion analysis. **Research + writing only** — this document changes no
> source code, no ADR, and not `TASKS.md`.
> **Role:** challenge, not endorse. Each major ReduntDB proposal is examined against how the
> reference systems named in `PLAN.md` §3 actually solve the same problem, with the explicit
> question: *is this a genuine improvement, an existing feature renamed, or an unnecessary
> reinvention?*
> **Canonical inputs:** [`reduntdb-overview.md`](../architecture/reduntdb-overview.md) (source of
> truth), `ADR-001`…`ADR-009`, `docs/plans/architecture/*`, `docs/inspirations/*`,
> `PLAN.md`, and the measured results in `docs/plans/benchmarks/*`.
> **Rule:** where an established system solves a problem better or more reliably, this document
> says so and recommends **adopting that approach** instead of a ReduntDB-specific one. No
> competitor is misrepresented; unverified claims are marked `[Assumption]`.

---

## 0. Method, scope, and label legend

### 0.1 How the eleven proposals were challenged

For each of the eleven proposals the same ten questions are answered **explicitly and in order**:

| # | Question |
|---|----------|
| Q1 | What problem does the proposal solve? |
| Q2 | How do existing databases solve this problem? (named systems + citation) |
| Q3 | What are the *actual* limitations of those solutions? |
| Q4 | Are those limitations architectural, operational, configuration, or application-design? |
| Q5 | What alternative designs exist? |
| Q6 | What does ReduntDB propose? |
| Q7 | What are the advantages of ReduntDB's proposal? |
| Q8 | What are the disadvantages / complexity / operational cost? |
| Q9 | Can the advantage be demonstrated by prototype / benchmark / correctness test? (yes/no + how) |
| Q10 | Verdict: **genuine improvement / existing feature renamed / unnecessary reinvention** (composite allowed), and — if an existing system solves it better — the recommended adoption. |

Q10 is a forced classification. Where a proposal is "existing feature renamed", that is **not** a
criticism by itself — adopting a proven idea is correct. It is a criticism only when ReduntDB
claims novelty for something that is standard, or reinvents machinery an existing system offers
for free.

### 0.2 Boundaries this analysis must respect (from `PLAN.md` §14, overview §4, and M3)

These are not challenged; they bound every recommendation below:

- No rewriting a working subsystem without justification; **do not weaken the M3 transaction
  guarantees** (durability ordering, torn-tail recovery, abort-and-retry).
- No replacing the storage engine without comparative evidence (only Experiment 1/2/3 results
  count, not opinion).
- No distributed transactions; no Raft/replication; no full SQL engine; no implementation of the
  entire projection engine; **no query-backed fields for Phase 0**; no unnecessary dependencies;
  no mocks/placeholders.
- No fabricated benchmarks. Only `results.md` measurements are facts; everything else is a
  hypothesis.

### 0.3 Label legend (used in §12 Findings classification)

| Label | Meaning |
|-------|---------|
| **KEEP** | The proposal is correct and sufficiently grounded; keep as-is. No change required. |
| **FIX** | There is a concrete defect (correctness, ambiguity, or a silently-wrong path) that must be corrected. |
| **IMPROVE** | The direction is right but under-specified; strengthen scope, testing, or operational detail. |
| **ADOPT** | An existing system's approach is better/more reliable; take it (or its proven mechanism) as-is. |
| **ADAPT** | Take an existing approach but change it to fit the flat-first/Phase-0 scope. |
| **DIFFERENTIATE** | The proposal's *combination* is a defensible differentiator worth prototyping; not novel in its parts. |
| **DEFER** | Correct but out of Phase 0/1 scope; keep tracked, do not build now. |
| **RESEARCH** | Unvalidated; must be resolved by a named experiment before any commitment. |

---

## 1. Proposal: Flat-first data modeling

### Q1. Problem it solves
Applications fit objects/records naturally but relational schemas force normalization, foreign
keys, and join-heavy reads. Flat-first storage promises self-contained records with globally
unique identity, so a read of one logical entity is one lookup, not a join graph.

### Q2. How existing databases solve it
MongoDB stores self-contained BSON documents with a client-generated `_id` and no enforced
foreign keys or joins in the model ([mongodb.md](../inspirations/mongodb.md) §2). SurrealDB
stores records with record IDs and record *links* over a KV foundation — conceptually the closest
analog ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §Systems).
Plain key-value stores (RocksDB, FoundationDB) are "flat" by construction; FoundationDB's Record
Layer adds typed records and secondary indexes on top of flat KV
([foundationdb.md](../inspirations/foundationdb.md) §4). Cassandra/ScyllaDB adopt
"denormalization-as-design" with a partition+clustering model instead of joins
([cassandra.md](../inspirations/cassandra.md) §2).

### Q3. Actual limitations of those solutions
- MongoDB's flat documents still embed **field names in every document** (not columnar) and
  allow unbounded nesting, which collides with the 16 MB document limit and the
  unbounded-array anti-pattern ([mongodb.md](../inspirations/mongodb.md) §9; MongoDB
  [limits](https://www.mongodb.com/docs/manual/reference/limits/)).
- Cassandra/ScyllaDB push denormalization *onto the application*, which must keep duplicate
  tables in sync by hand — an application-design burden, not a database feature
  ([cassandra.md](../inspirations/cassandra.md) §2).
- FoundationDB's KV is too primitive for the application to use directly; structured records
  require a layer the application (or the vendor) must write
  ([foundationdb.md](../inspirations/foundationdb.md) §4).

### Q4. Nature of the limitations
**Application-design** (Cassandra/ScyllaDB manual denormalization) and
**configuration/structural** (MongoDB's name-in-document encoding). None is purely
architectural — e.g. MongoDB's write-amplification limits are structural, but the "flat record
itself" works; the problems appear *around* flat records (indexing, denormalization), not *in*
the flat-record concept.

### Q5. Alternative designs
(a) Document trees (MongoDB); (b) wide-column/partition+clustering (Cassandra/ScyllaDB);
(c) ordered-KV + a record layer (FoundationDB); (d) relational-first with views/materialized
views (PostgreSQL). ReduntDB's flat-first is a variant of (a)/(c) without nesting guarantees and
with column-ID encoding instead of field names.

### Q6. What ReduntDB proposes
`data-model.md` DM-1: a record is a **self-contained, independently identified value** (flat,
not a tree); identity ≠ routing ≠ location; indexes are never embedded in the record
([data-model.md](../architecture/data-model.md)). Records are encoded by ADR-003 (compact typed
binary) rather than BSON.

### Q7. Advantages
No mandatory joins/FKs/normalization (principles #1–#4); the record is a clean KV value the
storage trait can hold without substrate leakage; identity is decoupled from location, so
migration never rewrites IDs (ADR-002/ADR-007). Combined with independent indexes, a flat record
is a defensible primitive.

### Q8. Disadvantages / complexity / operational cost
- "Flat" is not free: it removes the relational engine's ability to answer arbitrary access
  patterns, pushing that burden onto **indexes + projections** (which is where the real cost and
  novelty live).
- Without a join engine, correctness of denormalized data depends entirely on the projection
  engine — an unbuilt subsystem; until then, flat-first is a stance, not a demonstrated win.
- Field-name-free encoding couples every record to the **catalog** (schema-dependent decode).

### Q9. Demonstrable?
**Partially.** The *encoding* claim (flat typed binary is smaller/faster than BSON) is directly
measurable and **was measured** at the S tier (Experiment 1, `results.md` §3). The broader
"flat-first is a better foundation" claim is **not** demonstrable by micro-benchmark; it is a
positioning claim requiring an end-to-end workload, which Phase 0 does not yet run.

### Q10. Verdict
**Existing feature renamed (primary) + DIFFERENTIATE (weak).** A self-contained, client-ID'd,
join-free record is exactly what MongoDB documents and FoundationDB Record-Layer records already
are; "flat-first" mainly re-labels a known stance and removes nesting. What *might* differentiate
ReduntDB is not the record but the **combination** (flat records + first-class maintained
projections + independent plannable indexes + configurable consistency). **Recommendation:**
keep the record model, but stop presenting flatness itself as the innovation; position the
*differentiator* on the projection engine and re-verify the encoding vs an established serialization
(see Proposal 9, and §13 REC-6).

---

## 2. Proposal: Physical projections (first-class materialized, incrementally maintained read models)

### Q1. Problem it solves
Denormalized reads without read-time joins. A small source change should not trigger a full
recompute of a derived read model; freshness should be explicit, never silently stale.

### Q2. How existing databases solve it
- **Materialize** is the canonical reference: SQL materialized views maintained as collections of
  `(data, time, diff)` triples over differential dataflow, with **arrangements** (indexed retained
  collections) and **frontiers** that bound freshness
  ([materialize.md](../inspirations/materialize.md) §2–§3;
  [Materialize arrangements](https://materialize.com/docs/fundamentals/concepts/arrangements/)).
- **PostgreSQL** materialized views support only **full `REFRESH`** (non-incremental)
  ([PostgreSQL matviews](https://www.postgresql.org/docs/current/rules-materializedviews.html)).
- **MongoDB** has **no first-class materialized view**: it is emulated with `$out` (full replace)
  or `$merge` (manual merge), with **no lineage, no lag metadata, no incremental guarantee**
  ([mongodb.md](../inspirations/mongodb.md) §8; MongoDB
  [`$merge`](https://www.mongodb.com/docs/manual/reference/operator/aggregation/merge/)).
- **Cassandra/ScyllaDB** materialized views exist but are local, share the base partition, and
  inherit repair/limitation constraints ([cassandra.md](../inspirations/cassandra.md) §4;
  [Cassandra MV limitations](https://docs.datastax.com/en/cql-oss/3.3/cql/cql_using/knownLimitationsMV.html)).
- **SingleStore/Pinot/ClickHouse** maintain columnar/segment materializations for analytics, but
  their immutable-segment model conflicts with OLTP source writes
  ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §A.9).

### Q3. Actual limitations of those solutions
- PostgreSQL: non-incremental refresh ⇒ O(dataset) per update (rejected by ReduntDB for good
  reason).
- Materialize: powerful but a **general dataflow runtime** with a large retained-state/memory
  footprint and join-amplification blow-up; historically read-mostly; scaling one very large view
  is non-trivial ([materialize.md](../inspirations/materialize.md) §9).
- MongoDB/Cassandra: manual, untracked, staleness-blind, or limitation-ridden.

### Q4. Nature of the limitations
Materialize's limitations are **architectural** (general dataflow, retained state) and
**operational** (memory/coordination). PostgreSQL's are **architectural** (no incremental path).
MongoDB's are **product-scope/configuration**. Crucially, **none of these is an "unsolved"
limitation that requires a from-scratch engine**: Materialize already solves incremental
maintenance correctly.

### Q5. Alternative designs
(a) full-recompute views (PostgreSQL); (b) differential-dataflow IVM (Materialize);
(c) trigger/CDC + app-maintained tables (MongoDB `$merge`, Cassandra MV);
(d) columnar segment maintenance (Pinot). ReduntDB's proposal is a **bounded** IVM engine inside
an OLTP store.

### Q6. What ReduntDB proposes
ADR-006 / DR-006.1–4: persistent physical projections; **delta-based incremental maintenance**
with per-field-type operators; four field categories A–D; three sync modes; column lineage;
on-demand `QUERY MIMIC`; blue/green rebuilds ([projection-engine.md](../architecture/projection-engine.md),
[ADR-006](../decisions/ADR-006-projection-engine.md)).

### Q7. Advantages
Join-free O(1) indexed reads; per-field-type incremental cost (cost ∝ change, not dataset);
explicit lag metadata (never silent staleness); first-class status MongoDB lacks.

### Q8. Disadvantages / complexity / operational cost
High. Retained maintenance state; a lineage/dependency catalog to operate; idempotency + crash
resume; rebuild tooling; aggregates limited to decomposable functions; plus the LSM caveat that a
one-field change may physically rewrite bytes ([projection-engine.md](../architecture/projection-engine.md) §4.4).

### Q9. Demonstrable?
**Yes, conditionally.** Incremental-vs-recompute cost, fan-out behaviour, and lag per sync mode
are directly measurable — this is **Experiment 4**, not yet run (M5 not started per `TASKS.md`;
`results.md` Exp4 rows are `pending`). Correctness of delta maintenance (retraction on delete,
idempotent replay, aggregate equality) is a **correctness test**, also designable now. Until Exp4
runs, incremental maintenance is a hypothesis (see `conclusions.md` §1, which forbids claiming
IVM beats recompute absent measurement).

### Q10. Verdict
**Existing feature renamed (core) + DIFFERENTIATE (integration only).** Incremental view
maintenance is a solved, mature problem — Materialize implements it correctly on differential
dataflow, and the theory is classical (Gupta & Mumick,
[MV maintenance](https://www.cs.umd.edu/~nick/p/Fast_Enough/mumick.pdf);
[McSherry et al., Differential Dataflow, CIDR 2013](https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf)).
ReduntDB does **not** invent IVM, and its ADR-006 correctly **rejects** embedding the Timely
runtime. The defensible novelty is the **integration** of IVM into an OLTP store *with* configurable
per-projection sync modes and explicit lag — i.e. a **DIFFERENTIATE**, not a new algorithm.
**Recommendation:** keep the design, but (i) prototype only the *bounded* operators ReduntDB
actually needs (materialized copy, decomposable aggregates) — do **not** build a general dataflow
engine (EXPERIMENT-4 gate); (ii) adopt Materialize's proven **frontier/lag** semantics rather than
inventing freshness naming; (iii) state plainly that the differentiator is integration, not IVM.

---

## 3. Proposal: Column lineage (a queryable per-column origin catalog)

### Q1. Problem it solves
When an authoritative source column changes, the system must know *which* projection columns and
records depend on it, without developer-specified wiring.

### Q2. How existing databases solve it
- **Materialize**'s dataflow graph *is* a dependency graph; dependency is structural, not a
  separate catalog ([materialize.md](../inspirations/materialize.md) §10).
- **Data-catalog / ETL tooling** treats column-level lineage as a first-class artifact
  (e.g. [OpenLineage](https://openlineage.io/) column-lineage facets; dbt/warehouse lineage). This
  is a mature, standardized discipline outside the DB engine.
- **PostgreSQL/MongoDB/Cassandra** provide **no** dependency/lineage tracking for derived data
  ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §A.9 — "Dependency /
  lineage: none" for all three).

### Q3. Actual limitations of those solutions
Materialize's lineage is implicit in a compiled dataflow (harder to query as metadata). Catalog
lineage is external (not enforced by the engine). Relational engines simply have none.

### Q4. Nature of the limitations
**Architectural/product-scope**: no engine today both maintains derived data incrementally *and*
exposes queryable per-column lineage. This is a genuine gap, not a misconfiguration.

### Q5. Alternative designs
(a) structural graph (Materialize); (b) external catalog via OpenLineage; (c) declarative catalog
table in the engine (ReduntDB §2.2); (d) application-declared triggers.

### Q6. What ReduntDB proposes
A first-class, queryable **lineage catalog** per destination column: `source_table`,
`source_column`, `projection`, `destination_column`, `dependency_relationship`,
`transformation`, `schema_version`, `sync_state`
([projection-engine.md](../architecture/projection-engine.md) §2.2).

### Q7. Advantages
Single lookup answers "what does this source `(table, column)` affect?"; enables the dependency
registry → affected-resolver → incremental-planner pipeline; survives rebuilds via
`schema_version`; queryable by operators.

### Q8. Disadvantages / complexity / operational cost
The catalog becomes a second source of truth that **must stay consistent** with physical
projection state; a wrong or stale lineage entry silently drops a downstream update (a
correctness hazard, not just a perf one). It must be transactional with catalog/DDL changes, and
versioned across blue/green rebuilds.

### Q9. Demonstrable?
**Yes — as a correctness test more than a benchmark.** "Every dependent projection column is
updated when its source changes, and no non-dependent column is touched" is directly testable
(`projection-engine.md` §4.3 requirements 1–3). This is Exp4 correctness, not throughput.

### Q10. Verdict
**Existing feature renamed/adapted (from data-catalog lineage) + DIFFERENTIATE (only in that it is
engine-enforced).** Column-level lineage is a standard, standardized idea (OpenLineage) and
Materialize's operator graph is the equivalent mechanism. ReduntDB's contribution is making it a
**first-class, engine-enforced, queryable** object — an integration/DIFFERENTIATE, not a new
concept. **Recommendation:** keep it, but (i) model it using an existing lineage vocabulary
(OpenLineage-style facets) rather than inventing a bespoke schema; (ii) make the "lineage must
never drift from physical state" invariant a **correctness test** (FIX/IMPROVE).

---

## 4. Proposal: Query-backed fields (`QUERY MIMIC`)

### Q1. Problem it solves
Embedding an unbounded child collection (e.g. a user's millions of orders) into a projection row
would blow up storage and maintenance. Query-backed fields store a **compiled query definition**
and resolve the child set on demand instead ([projection-engine.md](../architecture/projection-engine.md) §3D).

### Q2. How existing databases solve it
- **Relational engines** answer "give me the child rows for this parent" with a **correlated
  query / lateral join / nested loop** — a standard query, not a stored column. PostgreSQL has
  `LATERAL`; MongoDB has `$lookup` (a join performed at query time)
  ([mongodb.md](../inspirations/mongodb.md) §8).
- **Materialize** avoids the blow-up by *not maintaining* the explosive join (bounded arrangement
  state); ReduntDB's own notes credit query-backed fields as the answer to Materialize's
  join-amplification risk ([materialize.md](../inspirations/materialize.md) §11).
- **View/procedure objects** (SQL views, stored procedures) already encode a reusable query by
  reference.

### Q3. Actual limitations of those solutions
Relational lateral joins are fine; the "limitation" is only that a *flat-first* store does not
have a generic join engine, so it cannot express "children of this parent" without one.

### Q4. Nature of the limitations
**Application-design / architectural by omission.** The limitation is self-imposed: having chosen
flat-first *and* avoided a join engine, ReduntDB needs *some* mechanism for parent→children.

### Q5. Alternative designs
(a) **Normalize** child rows and query them with a lateral/indexed query (relational answer);
(b) embed with a hard bound (bounded JSON field, category C); (c) maintain the join (Materialize
arrangement) and accept blow-up; (d) a **stored query / view object** resolved on demand (the
standard form of ReduntDB's idea).

### Q6. What ReduntDB proposes
`col QUERY MIMIC FROM child WHERE child.parent = this.id` storing a **compiled query definition**
(never records), exposed as a **dedicated query API** with predicate pushdown, index selection,
keyset pagination, limits, timeouts, snapshot awareness, and resource ceilings
([projection-engine.md](../architecture/projection-engine.md) §3D; overview §3.3).

### Q7. Advantages
Bounded storage; no join blow-up; data is source-fresh by construction; avoids maintaining a
high-cardinality relationship.

### Q8. Disadvantages / complexity / operational cost
- It requires **a query engine** (index selection, pagination, timeouts, cancellation) — the very
  thing a join engine provides, reintroduced under another name.
- Per-access cost, not a materialized read; cursor lifetime/snapshot interaction is an open
  question ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) Gaps #18, #24).
- The apparent "flat-first" win is partially undone: the mechanism that recovers relational
  ergonomics is effectively a join.

### Q9. Demonstrable?
**Yes, but only post-Phase-0.** The advantage (bounded storage vs join blow-up) is measurable in
**Experiment 5** (`query-mimic.md`), and correctness (equivalence to the equivalent query) is
testable. **However**, the constraint set for *this* review says query-backed fields must **not**
be recommended for Phase 0 ([PLAN.md §14]; `DR-006.4` is Phase 0 *stretch* via Exp5, not Phase 1
delivery). Exp5 is **not started**.

### Q10. Verdict
**Unnecessary reinvention (primary) — DEFER.** A stored, on-demand query definition is essentially
a **view / lateral query / correlated subquery**, and the problem it solves (parent→children
without embedding) is *exactly* what normalization + joins solve — the thing flat-first set out to
avoid. ReduntDB is re-inventing a narrow join engine to fix a problem its own stance created.
**Recommendation (constraint-compliant):** **DEFER query-backed fields out of Phase 0/1**; if
large child sets must be served, use a bounded JSON field (category C) or expose a **named query**
through the ordinary query layer rather than a bespoke per-column "field". Do not build the
dedicated API now; record it in `TASKS.md` as deferred with an Exp5 gate.

---

## 5. Proposal: Independent indexes (never embedded; canonical `IndexKey`)

### Q1. Problem it solves
Records must be queryable by many access paths without embedding index data; equality (hash) and
ordered (range) lookups must agree.

### Q2. How existing databases solve it
This is universal and long-solved: PostgreSQL stores indexes as separate structures of `TID`s
([postgresql.md](../inspirations/postgresql.md) §4); MongoDB indexes are separate WiredTiger
B-trees ([mongodb.md](../inspirations/mongodb.md) §4); FoundationDB and TiKV maintain indexes as
**additional transactional KV entries** ([foundationdb.md](../inspirations/foundationdb.md) §4;
[feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §A.4). The
**order-preserving key encoding** is FoundationDB's **Tuple Layer** — the exact precedent ReduntDB
cites ([foundationdb.md](../inspirations/foundationdb.md) §4; FoundationDB
[developer guide](https://apple.github.io/foundationdb/developer-guide.html)).

### Q3. Actual limitations of those solutions
- Commit-time index maintenance **multiplies write amplification with index count** — a real,
  documented cost (PostgreSQL "update = new version + all indexes";
  [postgresql.md](../inspirations/postgresql.md) §11). It is a *cost*, not a defect.
- Hand-rolled per-layer indexes (FoundationDB) push the burden onto the application; ReduntDB's
  advantage is making indexes first-class objects instead.

### Q4. Nature of the limitations
**Architectural/trade-off** (write amplification is inherent) and **product-scope** (who owns
index management). Neither is a misconfiguration.

### Q5. Alternative designs
(a) embedded index representation in the record (rejected — overview principle #11);
(b) per-index ad-hoc encoding (rejected — silent divergence);
(c) one canonical order-preserving `IndexKey` shared by all kinds (chosen);
(d) delegate keys to the engine's native comparator (rejected — leaks substrate).

### Q6. What ReduntDB proposes
ADR-004 / IDX-1–7: a modular `Index` trait; `HashIndex` (equality) + `OrderedIndex` (B-tree range
/ prefix / composite / covering); **one canonical order-preserving `IndexKey`** as the shared
contract; commit-time transactional maintenance; online build; recovery via WAL replay
([indexing.md](../architecture/indexing.md), [ADR-004](../decisions/ADR-004-indexing.md)).

### Q7. Advantages
Indexes are independent of physical storage; hash equality and ordered comparison agree **by
construction**; composite prefix scans fall out of byte-lexicographic order; covering indexes give
index-only reads; a narrow trait absorbs future index types.

### Q8. Disadvantages / complexity / operational cost
Every indexable type needs a codec (a missed type is a latent bug); commit cost scales with index
count `k`; changing the canonical encoding forces a full index rebuild; composite ordering must
follow the equality→range→sort (ESR) discipline or the index is wasted.

### Q9. Demonstrable?
**Yes.** Exp2 (indexing) measures the canonical-encoding cost and fuzzes prefix collisions; the
write-amplification of `k` indexes is measured by Exp2/Exp3. Partially measured at S tier
(`results.md` §4/§5); full tiers + fuzzing pending. This is the **best-instrumented proposal** in
Phase 0.

### Q10. Verdict
**Existing feature, correctly adopted (KEEP/ADOPT).** Independent, commit-time-maintained indexes
are the industry norm (PostgreSQL, MongoDB, FoundationDB, TiKV), and the canonical order-preserving
key is FoundationDB's **proven Tuple Layer**, not a ReduntDB invention. No reinvention here; the
decision is sound and well-cited. **Recommendation:** KEEP; explicitly credit FoundationDB's tuple
layer as the source; treat ESR composite ordering as adopted-from-MongoDB guidance (already done).

---

## 6. Proposal: UUIDv7 identities

### Q1. Problem it solves
Globally unique record identity **without a central allocator**, time-sortable for index locality,
stable across migration, decoupled from routing/location.

### Q2. How existing databases solve it
- **RFC 9562 UUIDv7** is a standard (48-bit ms timestamp + randomness)
  ([RFC 9562](https://www.rfc-editor.org/rfc/rfc9562)).
- **MongoDB ObjectId**: 12 bytes, client-generated, no allocator, ~second-sortable
  ([mongodb.md](../inspirations/mongodb.md) §2; MongoDB
  [ObjectId](https://www.mongodb.com/docs/manual/reference/bson-types/#objectid)).
- **Snowflake** IDs: 64-bit, k-sorted, but require a allocated worker-id (coordination)
  ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §B.2). **ULID**:
  128-bit, time-sortable, no allocator ([ULID spec](https://github.com/ulid/spec)).
- Relational engines default to **sequential integer** or DB-generated UUIDs.

### Q3. Actual limitations of those solutions
- ObjectId is only **second**-granularity (weaker locality) and BSON-specific (12 bytes not
  native elsewhere).
- Snowflake needs coordination and is not portable across migration.
- Sequential integers need a central counter (a hotspot) and leak insertion order.
- **Time-sortable IDs create a monotonic-write hotspot** (all inserts hit the right-most page /
  last chunk) — a known issue CockroachDB mitigates with hash-sharded indexes
  ([CockroachDB hash-sharded indexes](https://www.cockroachlabs.com/docs/stable/hash-sharded-indexes.html);
  [feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §B.2).

### Q4. Nature of the limitations
**Architectural/design** (granularity, allocator requirement, hotspot) and **portability**.

### Q5. Alternative designs
(a) UUIDv7; (b) ObjectId-like 12-byte; (c) ULID; (d) Snowflake 64-bit; (e) sequential integer
(forbidden by principle #5).

### Q6. What ReduntDB proposes
ADR-002 (Final, Phase 1): **UUIDv7** — 128-bit, ms time-sortable, client-generated, no allocator,
placed in the fixed 16-byte header slot of ADR-003, bytes = sort order = primary index key
([ADR-002](../decisions/ADR-002-record-identifiers.md)).

### Q7. Advantages
Standard (RFC 9562); no ID service/SPOF; time-sortable bytes double as the ordered primary key;
stable across migration; identity ≠ routing ≠ location.

### Q8. Disadvantages / complexity / operational cost
16 bytes vs 8–12 (inflates headers and every index entry); millisecond-clock monotonicity must be
handled; sort order is only *approximate* under concurrency; **left-most insert hotspot** under
high write concurrency (needs bucketing, ADR-007, or hash-sharding-style mitigation).

### Q9. Demonstrable?
**Yes.** PLAN.md §4.1 defines the exact dimensions: storage overhead, index size, insert
throughput (ordered vs random), cache locality, distributed spread — measured in Exp1. **Not yet
run** across the UUIDv7-vs-ObjectId comparison (`results.md` Exp1 rows are S-tier only; the
UUIDv7-vs-ObjectId axis is `pending`). `conclusions.md` §1 forbids claiming UUIDv7 is faster than
ObjectId absent measurement.

### Q10. Verdict
**Existing feature, correctly adopted (KEEP/ADOPT).** UUIDv7 is a published standard; ReduntDB
invents nothing. The choice is sound and the trade-offs are honestly stated. **Recommendation:**
KEEP the decision; **RESEARCH the two unmeasured claims** — the 16-byte cost vs a 12-byte ID, and
the monotonic-write hotspot — via Exp1 and, if the hotspot materializes, treat bucketing (DR-007.8)
as the mitigation rather than abandoning UUIDv7. Do not claim UUIDv7 is faster than alternatives
until measured.

---

## 7. Proposal: Virtual partitions (fixed count + stable hashing + epochs)

### Q1. Problem it solves
Horizontal scale with minimal data movement on membership change; routing must not depend on node
count (`hash(key) % node_count` remaps nearly everything).

### Q2. How existing databases solve it
This is a **solved, standard** problem: Cassandra/ScyllaDB **vnodes/tablets**, CockroachDB
**ranges** + leaseholders, YugabyteDB **tablets**, MongoDB **chunks**, DynamoDB **partitions**,
TiKV **regions** ([cassandra.md](../inspirations/cassandra.md) §7;
[scylladb.md](../inspirations/scylladb.md) §7; [feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md)
§A.7 — "Partition unit: token / vnode / tablet / region / chunk"). The node-count-independent
routing + fencing idea is also **Dynamo** consistent hashing + **Raft terms** / Kleppmann
**fencing tokens** ([Dynamo, SOSP 2007](https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf);
[Kleppmann, fencing tokens](https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html)).

### Q3. Actual limitations of those solutions
- Cassandra/ScyllaDB token ownership is **coupled to node count** until tablets (vnodes soften
  but do not fully decouple) ([scylladb.md](../inspirations/scylladb.md) §11).
- MongoDB shard keys are effectively **immutable** and hot ranges become **jumbo chunks** that
  stall balancing ([mongodb.md](../inspirations/mongodb.md) §7/§9).
- Rendezvous/HRW has `O(N)` lookup cost and spread variance at small N — a real trade-off vs a
  consistent-hashing ring.

### Q4. Nature of the limitations
**Architectural** (node-count coupling, immutable shard keys) — and this is precisely the axis on
which systems have been *actively improving* (vnodes → tablets). ReduntDB's target (fixed VPs
independent of node count) is the same direction the field already moved.

### Q5. Alternative designs
(a) modulo (unusable); (b) consistent hashing + ring; (c) rendezvous/HRW + explicit map (chosen);
(d) fixed VP count + stable hash + epoch map (ReduntDB); (e) range-based + split/merge
(Cockroach/Yugabyte).

### Q6. What ReduntDB proposes
ADR-007: fixed VP count (**candidate 4096**), independent of node count; **rendezvous/HRW**
placement with an epoch-stamped explicit partition map; ownership epochs/fencing tokens;
colocation; bucketing; per-partition Raft RF=3 ([ADR-007](../decisions/ADR-007-partitioning.md),
[partitioning.md](../architecture/partitioning.md)).

### Q7. Advantages
Node-count independence (the explicit correction over ScyllaDB's coupled ring); movement
quantized to whole VPs (~1/(N+1)); fencing guards split-brain; colocation keeps transactions/
maintenance local; scaling per-partition, not via a global bottleneck.

### Q8. Disadvantages / complexity / operational cost
An indirection (partition map) + routing layer; per-VP metadata and (later) per-VP Raft-group
overhead; bucketing forces a fan-out-capable query path; **4096 and rendezvous are candidates, not
proven**; automatic split is deferred.

### Q9. Demonstrable?
**Yes.** Exp7 is a **virtual-partition simulator** measuring movement % and spread variance under
join/leave; the movement percentages in ADR-007 are explicitly "structural expectations validated
by the Exp7 simulator", not measurements (`results.md` Exp7 is `pending`). RP count selection is a
configuration study, not throughput benchmarking.

### Q10. Verdict
**Existing feature renamed (primary).** Fixed VPs + stable hashing + epochs is, functionally,
**vnodes/tablets/regions/chunks** with a different name; node-count decoupling is what vnodes and
tablets already chase. The parts are all standard (Dynamo hashing, Raft-term/epoch fencing). The
minor DIFFERENTIATE is making the VP count **fully node-independent with an explicit epoch map** as
the *only* routing path — a cleaner formulation, not new machinery. **Recommendation:** keep, but
(i) frame it as "tablet-style partitioning", citing ScyllaDB tablets / Yugabyte tablets, not as a
new concept; (ii) **RESEARCH** (Exp7) the RP count and HRW-vs-consistent-hashing spread before
fixing 4096; (iii) ensure fencing is implemented as the standard epoch check (already specified).
Do **not** add Raft/replication now (constraint).

---

## 8. Proposal: Shard-per-core execution

### Q1. Problem it solves
A multi-threaded DB with shared mutable state stops scaling as cores increase (lock contention,
cache-line bouncing, cross-socket traffic). Goal: adding cores adds throughput.

### Q2. How existing databases solve it
**ScyllaDB** is the canonical answer: one shard per core, **Seastar** shared-nothing runtime, CPU
pinning, per-shard memory arenas, cooperative single-threaded event loops, cross-shard message
passing with bounded queues ([scylladb.md](../inspirations/scylladb.md) §6;
[ScyllaDB shard-per-core](https://www.scylladb.com/product/technology/shard-per-core-architecture/);
[Seastar](https://seastar.io/)). PostgreSQL does the opposite (process-per-connection + shared
buffer pool) and accepts the scaling ceiling ([postgresql.md](../inspirations/postgresql.md) §6).

### Q3. Actual limitations of those solutions
- Shared-buffer designs cap scaling (the problem itself).
- Seastar's cooperative model has a **starvation hazard**: a long task blocks its core
  ([scylladb.md](../inspirations/scylladb.md) §11) — a real, inherent risk, not a misconfiguration.

### Q4. Nature of the limitations
**Architectural** (shared state) and **architectural/operational** (cooperative starvation). This
is a genuinely architectural problem with a proven architectural answer — ScyllaDB.

### Q5. Alternative designs
(a) shared-memory + locks (rejected); (b) shard-per-core shared-nothing (chosen); (c)
process-per-core; (d) async-everywhere (`tokio` per op) — rejected as overhead.

### Q6. What ReduntDB proposes
ADR-008: shard-per-core, shared-nothing; **synchronous local execution**; async (Tokio) only for
network/IO/cross-shard; bounded cross-shard queues; batching; NUMA-aware placement; modular
monolith ([ADR-008](../decisions/ADR-008-concurrency-model.md)).

### Q7. Advantages
No lock contention on hot data; throughput grows with cores; predictable low-overhead local
execution; a clean async/sync seam; one deployable (low ops complexity).

### Q8. Disadvantages / complexity / operational cost
A partition is bound to a shard (cross-shard work is message-passed and must be bounded/
back-pressured); a long task can block a core; pinning + NUMA + per-shard allocators add design
care; the runtime shape (single Tokio runtime vs one per shard) is unresolved.

### Q9. Demonstrable?
**Yes, directly.** Exp6 measures throughput vs core/shard count and locates contention; scaling
curves are the entire point. `results.md` Exp6 is `pending` (M3 measured transactions, not
per-core scaling). This is the cleanest "does the hypothesis hold?" experiment available.

### Q10. Verdict
**Existing feature, correctly adopted (KEEP/ADOPT).** This is the ScyllaDB/Seastar model,
explicitly credited as such (ADR-008 §References). No reinvention. **Recommendation:** KEEP; the
only improvement is to resolve the runtime-shape open question (ADR-008 §9) and to define the
starvation-mitigation policy up front (bound per-shard work, offload heavy background jobs), which
ADR-008 already flags. Validate with Exp6 before leaning on the scaling claim.

---

## 9. Proposal: Typed binary records (compact header + sorted typed field array)

### Q1. Problem it solves
A record must be small, dense, self-describing enough to skip unknown fields, cheap to verify, and
extensible — never JSON-by-default.

### Q2. How existing databases solve it
- **BSON** (MongoDB): length-prefixed typed elements but **field names inside every document**
  ([mongodb.md](../inspirations/mongodb.md) §2; [BSON spec](https://bsonspec.org/)).
- **PostgreSQL tuple + TOAST**: fixed header, out-of-line large values
  ([postgresql.md](../inspirations/postgresql.md) §2).
- Generic serialization formats: **Protocol Buffers** (varint/zigzag), **Apache Avro** (schema +
  column IDs), **MessagePack**, **Cap'n Proto / FlatBuffers** (zero-copy), **SQLite record
  format** ([Protobuf encoding](https://protobuf.dev/programming-guides/encoding/)).

### Q3. Actual limitations of those solutions
BSON pays for repeated field names and is not columnar. Protobuf/Avro are **general-purpose wire
formats**, not tuned for on-disk page-friendly records with O(1) field skip (though Avro's schema
+ column index is conceptually close). None is *wrong*; each optimizes a different target.

### Q4. Nature of the limitations
**Trade-off/structural** (encoding density vs schema-dependence vs ecosystem). The relevant
limitation for ReduntDB is that it is **hand-rolling a new binary format** where established
formats exist — a correctness/effort risk, not a competitor defect.

### Q5. Alternative designs
(a) JSON text (rejected); (b) BSON-like (rejected); (c) compact typed binary + CRC (chosen);
(d) an established format (Avro/Protobuf/Cap'n Proto/FlatBuffers); (e) per-record columnar.

### Q6. What ReduntDB proposes
ADR-003 / RF-1: header (`format_version`, 16B `record_id`, varints) + sorted typed field array
(column IDs, type tags, length-prefixed payloads) + trailing CRC32; JSON only as bounded
`JSON(n)`; out-of-line overflow above a threshold (candidate 4 KiB)
([record-format.md](../architecture/record-format.md), [ADR-003](../decisions/ADR-003-record-format.md)).

### Q7. Advantages
Denser than JSON/BSON for typed data (no per-value key strings; varint/zigzag integers); a single
forward decode pass with cheap field skipping; one representation for tables and projections; a
JSON escape hatch without paying JSON on the hot path; skippable, versioned extension.

### Q8. Disadvantages / complexity / operational cost
Schema-dependent decode (catalog coupling); not human-readable; **versioning is a corruption
hazard** (a wrong skip rule silently corrupts); overflow adds an out-of-line reclaim
responsibility; layout (overflow threshold, null-bitmap, CRC choice, decimal form) is
**unfrozen** and revisable — meaning Phase 1 must treat format v1 as provisional.

### Q9. Demonstrable?
**Yes.** Encode/decode cost, size, and memory are measured in Exp1 (partially measured at S tier,
`results.md` §3). The *comparative* question "is a bespoke format better than Avro/Protobuf/Cap'n
Proto for this workload?" is **not** in the current experiment design — it is an unaddressed
`[Assumption]`.

### Q10. Verdict
**Existing feature (compact typed binary is standard) — with an unnecessary-reinvention risk.**
Compact typed binary with column IDs is essentially **Avro's schema + field-index** model or a
trimmed Protobuf; the CRC-framed, page-friendly layout is a reasonable *specialization*, not a new
idea. The reinvention risk is **building and maintaining a bespoke on-disk format** (a famous
source of silent corruption) when established, battle-tested formats exist. **Recommendation:**
KEEP the format (it is defensible and Phase-0-scoped), but **RESEARCH/ADOPT** — evaluate at least
one established format (e.g. Avro or Cap'n Proto's zero-copy layout) as a design reference or
actual encoder (REC-6), and make the format-version skip rule a **fuzz/property test** (FIX). Do
not expand the format surface beyond what Exp1 validates.

---

## 10. Proposal: Projection consistency modes (SYNC ATOMIC / ASYNC / DEFERRED)

### Q1. Problem it solves
Per-projection trade-off between write latency and freshness, with **no silent staleness**; a
source write must not always pay projection-maintenance cost.

### Q2. How existing databases solve it
- **Tunable consistency** is standard: Cassandra/ScyllaDB consistency levels (`ONE`/`QUORUM`/`ALL`)
  ([cassandra.md](../inspirations/cassandra.md) §8); MongoDB **read/write concern**
  ([mongodb.md](../inspirations/mongodb.md) §5); CockroachDB follower-read staleness bounds.
- **Materialize** exposes a **frontier** and `AS OF` — bounded staleness is explicit
  ([materialize.md](../inspirations/materialize.md) §8;
  [Materialize IVM](https://materialize.com/blog/ivm-database-replica/)).
- **PostgreSQL/MongoDB materialized views**: full refresh (stale by construction, no named modes).

### Q3. Actual limitations of those solutions
Relational engines bind freshness to *derived objects* that are either always-fresh-and-slow or
manual-and-stale — no **per-object named modes**. Streaming engines (Materialize) expose freshness
but not an OLTP write-latency choice. No system names "atomic vs async vs deferred" per derived
object with mandatory lag metadata.

### Q4. Nature of the limitations
**Product-scope/architectural**: no engine offers per-derived-object consistency modes in an OLTP
store. This is a **genuine gap** (unlike Proposals 2/5/6/8).

### Q5. Alternative designs
(a) always-atomic (destroys write throughput — rejected); (b) always-async (silent lag);
(c) configurable three modes with exposed lag (chosen); (d) read-your-writes tokens / source-routed
reads ([projection-engine.md](../architecture/projection-engine.md) §6).

### Q6. What ReduntDB proposes
DR-006.3: `SYNC ATOMIC` (shared transaction boundary), `SYNC ASYNC` (durable worker off the commit
log), `SYNC DEFERRED` (batch/schedule); each with a **documented guarantee** and **mandatory lag
metadata** (`last_applied_source_commit`, `projection_version`, `pending_changes`, `sync_lag`,
`failed_update_count`); ATOMIC aborts the source if the projection cannot commit
([projection-engine.md](../architecture/projection-engine.md) §5).

### Q7. Advantages
Per-projection choice; never silently stale; lag is inspectable; ATOMIC never reports current when
stale.

### Q8. Disadvantages / complexity / operational cost
More states/metadata to test; must guarantee "never report stale as current" under every failure
path; idempotency/retry burden on ASYNC/DEFERRED; ATOMIC incurs cross-partition cost if not
colocated; lag/failure surfaces operators must monitor.

### Q9. Demonstrable?
**Yes.** Lag under each mode, and "reads never observe a projection claimed current while stale",
are directly testable (Exp4 correctness + lag measurement). Not yet run.

### Q10. Verdict
**Genuine improvement (integration) + DIFFERENTIATE.** No *mechanism* is new — tunable consistency,
read-your-writes, and lag frontiers all exist — but bundling them as **per-projection named modes
with mandatory lag metadata and an ATOMIC that aborts** is a defensible, if modest, differentiator.
**Recommendation:** KEEP, but (i) adopt standard freshness vocabulary (Materialize `AS OF`/frontier,
MongoDB read/write concern) instead of inventing naming (IMPROVE); (ii) make "never stale-as-current"
a correctness test per mode (FIX); (iii) do not build ASYNC/DEFERRED workers in Phase 0 beyond what
Exp4 covers (do not implement the entire projection engine — constraint).

---

## 11. Proposal: Distributed transaction boundaries (what ReduntDB does *not* do)

### Q1. Problem it solves
Avoid a global coordinator / 2PC on the ordinary write path; keep source writes local and fast;
defer cross-node atomicity.

### Q2. How existing databases solve it
- **FoundationDB**: unbundled transactions, **OCC + resolvers**, strictly serializable across a
  sharded keyspace, with **documented hard limits** (transaction lifetime on the order of seconds
  and a size bound) precisely because the conflict window is finite
  ([foundationdb.md](../inspirations/foundationdb.md) §5–§6; FoundationDB
  [known limitations](https://apple.github.io/foundationdb/known-limitations.html)).
- **CockroachDB**: serializable-by-default + per-range Raft + **2PC** for cross-range transactions
  ([Pavlo et al., "What's Really New with NewSQL?", SIGMOD Record 2016](https://dl.acm.org/doi/10.1145/3005729.3005730);
  Taft et al., SIGMOD 2020).
- **TiKV/TiDB**: **Percolator 2PC** over a timestamp oracle (PD/TSO)
  ([feature-analysis-matrix.md](../inspirations/feature-analysis-matrix.md) §B.5,
  [tikv.md](../inspirations/tikv.md) §5).
- **MongoDB/Cassandra**: multi-document transactions (4.0+) / limited multi-partition
  transactions, both with clear costs ([mongodb.md](../inspirations/mongodb.md) §5).

### Q3. Actual limitations of those solutions
Distributed atomicity costs latency (extra round trips / quorum / 2PC) and, for OCC designs, is
**hostile to hot keys** (FoundationDB's single most-cited limitation is retry storms under
write-write conflict; [foundationdb.md](../inspirations/foundationdb.md) §9). These are
**inherent costs**, not defects.

### Q4. Nature of the limitations
**Architectural** (coordination is inherently expensive). ReduntDB's answer is not to solve them
but to **avoid the need** via colocation (ADR-007) and local scopes (ADR-005 scopes 1–3).

### Q5. Alternative designs
(a) 2PC/Percolator (CockroachDB/TiKV); (b) unbundled OCC resolvers (FoundationDB);
(c) no distributed tx — local scopes + colocation (ReduntDB/Phase 0); (d) leaderless LWW
(Cassandra/ScyllaDB — rejected, loses updates under skew, no SI).

### Q6. What ReduntDB proposes
ADR-005: MVCC snapshot chains + framed WAL + OCC → **snapshot isolation, single-node first**;
scopes 1–3 (single-record, one-partition, same-node multi-partition) in Phase 0; scopes 4–5
(multi-node, cross-shard) **deferred**; no global coordination on the write path; a
**guarantee-ledger rule** that never claims ACID beyond what is implemented
([transaction-model.md](../architecture/transaction-model.md), [ADR-005](../decisions/ADR-005-transaction-model.md)).
M3 implements scopes 1–2 with measured WAL+MVCC+OCC (`results.md` §6).

### Q7. Advantages
Fast local writes (no network RTT); honest conflict semantics (abort-and-retry); a substrate-
independent durability story; a documented guarantee boundary; matches the M3-validated design.

### Q8. Disadvantages / complexity / operational cost
GC/reclamation subsystem; abort-and-retry burden under contention; a **deferred** distributed path
leaves some future workloads without cross-node atomicity; the split between the ReduntDB WAL and
redb's internal WAL must be documented (guarantee-ledger rule).

### Q9. Demonstrable?
**Partially, and partly already done.** Single-node WAL/MVCC/OCC correctness and durability are
**measured and tested** (M3, `results.md` §6; `redunt-tx` tests). Abort rates under contention and
GC-horizon cadence are Exp3/Exp6, still open. Note M3's honest limits: **process-crash** recovery
is demonstrated, **power-loss** durability is *not* claimed.

### Q10. Verdict
**Correct deferral — not an improvement, not a reinvention (KEEP/DEFER).** ReduntDB is not
proposing a novel distributed-transaction design; it is **declining to build one** in Phase 0 and
adopting the proven single-node model (MVCC + WAL + OCC) that FoundationDB/TiKV validate. That is
the right call. **Recommendation:** KEEP the deferral and the guarantee ledger; do **not** build
distributed transactions, Raft, or 2PC (explicit constraints). If cross-node atomicity is ever
needed, **ADOPT Percolator/2PC** rather than inventing a protocol — record this as a documented
future direction, not Phase-0 work. Preserve the M3 guarantees exactly: durability ordering
(WAL fsync before visibility), torn-tail recovery, first-committer-wins — do **not** weaken them.

---

## 12. Findings classification

Every finding from §1–§11, each with exactly one primary label (secondary labels in parentheses).

### 12.1 Proposal-level verdicts

| # | Proposal | Q10 verdict | Primary label | Secondary |
|---|----------|-------------|---------------|-----------|
| 1 | Flat-first data modeling | Existing feature renamed | ADAPT | DIFFERENTIATE (weak) |
| 2 | Physical projections | Existing feature renamed (core) | DIFFERENTIATE | ADOPT (Materialize mechanisms) |
| 3 | Column lineage | Existing/standard idea, engine-enforced | ADAPT | DIFFERENTIATE, IMPROVE |
| 4 | Query-backed fields | Unnecessary reinvention | DEFER | — |
| 5 | Independent indexes | Existing feature, correctly adopted | KEEP | ADOPT (FoundationDB tuple layer) |
| 6 | UUIDv7 identities | Existing standard, correctly adopted | KEEP | ADOPT, RESEARCH |
| 7 | Virtual partitions | Existing feature renamed (vnodes/tablets) | ADAPT | RESEARCH (RP count, HRW) |
| 8 | Shard-per-core execution | Existing feature, correctly adopted | KEEP | ADOPT (ScyllaDB/Seastar) |
| 9 | Typed binary records | Existing feature; bespoke-format risk | KEEP | RESEARCH, FIX (version-skip fuzz) |
| 10 | Projection consistency modes | Genuine improvement (integration) | DIFFERENTIATE | IMPROVE, FIX (stale-as-current test) |
| 11 | Distributed tx boundaries | Correct deferral | DEFER | KEEP |

### 12.2 Itemized findings

| ID | Finding | Label |
|----|---------|-------|
| F-1 | "Flat-first" is a re-labeling of document/KV records without nesting; the record itself is not the differentiator. | ADAPT |
| F-2 | The real differentiator is the *combination* (flat records + maintained projections + independent plannable indexes + configurable consistency); position there, not on flatness. | DIFFERENTIATE |
| F-3 | Incremental view maintenance is a solved problem (Materialize/differential dataflow; Gupta & Mumick); ReduntDB must not claim it as novel. | ADAPT |
| F-4 | ADR-006 correctly rejects embedding the Timely/Differential runtime; this restraint should be preserved (bounded operators only). | KEEP |
| F-5 | Exp4 (incremental vs recompute, fan-out, lag) has not run; no IVM advantage may be claimed yet. | RESEARCH |
| F-6 | Column lineage is standardized externally (OpenLineage) and structural in Materialize; adopt an existing vocabulary and enforce "lineage never drifts from physical state" as a correctness test. | ADAPT / IMPROVE |
| F-7 | Query-backed fields reinvent a view/lateral query and reintroduce a narrow join engine to fix a problem flat-first created; defer out of Phase 0/1. | DEFER |
| F-8 | Independent indexes + canonical order-preserving key are the industry norm and FoundationDB's tuple layer; no change needed. | KEEP |
| F-9 | UUIDv7 is a published standard; the choice is sound. The 16-byte cost and the monotonic-write hotspot are unmeasured. | RESEARCH |
| F-10 | Virtual partitions are functionally vnodes/tablets; frame as such. RP count (4096) and HRW-vs-consistent-hashing spread are unproven. | ADAPT / RESEARCH |
| F-11 | Shard-per-core is the ScyllaDB/Seastar model, correctly adopted; resolve runtime shape and starvation policy up front. | KEEP / IMPROVE |
| F-12 | Typed binary records are standard (Avro/Protobuf-like); the bespoke on-disk format's version-skip rule is a silent-corruption hazard and must be fuzz/property tested. | FIX |
| F-13 | No comparison exists between the bespoke record format and an established format (Avro/Cap'n Proto); add it as a design-reference evaluation. | RESEARCH |
| F-14 | Projection consistency modes bundle existing ideas into a per-projection contract; adopt standard freshness vocabulary. | IMPROVE |
| F-15 | "Never report a projection as current when stale" must be a per-mode correctness test, not only a metadata surface. | FIX |
| F-16 | Declining distributed transactions in Phase 0 is correct; adopt Percolator/2PC only if ever needed, never invent one. | DEFER / ADOPT |
| F-17 | The M3 guarantees (WAL fsync-before-visibility, torn-tail recovery, first-committer-wins) must be preserved verbatim; any change requires regression tests. | FIX (guard) |
| F-18 | Exp6 (core scaling) and Exp7 (partition movement) have not run; scaling/movement claims remain hypotheses. | RESEARCH |
| F-19 | M3 demonstrates process-crash recovery but not power-loss durability; keep this honesty in every claim. | KEEP |
| F-20 | Several proposals are "existing feature renamed"; correctness of the *framing* (not the mechanics) is the actionable fix across the board. | IMPROVE |

---

## 13. Justified-change recommendations

Prioritized, concrete, and compliant with the §0.2 constraints. "Target" names the exact file/ADR/
`TASKS.md` edit. Regression tests are mandatory for anything touching durability, transactions, or
recovery.

| ID | Prio | Label | Recommendation | Target (file / ADR / TASKS.md) | Regression test required? |
|----|------|-------|----------------|-------------------------------|---------------------------|
| REC-1 | P0 | FIX | Add a **property/fuzz test** that the ADR-003 format-version skip rule and the ADR-009 version-key ordering never return a wrong field or wrong latest version, across the full `u64` `commit_ts` domain and formaligned/truncated records. | `crates/redunt-*` format/keyspace tests; reference in [ADR-003](../decisions/ADR-003-record-format.md) §Finality and [ADR-009](../decisions/ADR-009-order-preserving-key-encoding.md) (already partly covered). | **Yes** — correctness; protects silent corruption. |
| REC-2 | P0 | FIX (guard) | Freeze the M3 guarantees: assert **WAL `fsync` precedes visibility/publish** and **torn-tail truncation** in an end-to-end crash test; forbid changes that reorder them. | `crates/redunt-tx` `tests/recovery.rs`; note in [transaction-model.md](../architecture/transaction-model.md) and ADR-005 "Implementation status (M3)". | **Yes** — durability/recovery; child-process `SIGABRT` already used. |
| REC-3 | P1 | RESEARCH | **Do not** fix 4096 VPs or HRW as final. Run the **Exp7** simulator to choose RP count and compare rendezvous vs consistent hashing spread at small N; record the result before Phase 1 partitioning. | `docs/plans/experiments/partitioning.md`; `results.md` Exp7; [ADR-007](../decisions/ADR-007-partitioning.md) revisit trigger; `TASKS.md`. | No (simulator study) — but add a determinism test for the routing map. |
| REC-4 | P1 | RESEARCH | Measure the two open UUIDv7 claims — 16-byte storage/index cost **and** the monotonic left-most insert hotspot — via Exp1 (UUIDv7 vs a 12-byte ObjectId-like ID); if the hotspot appears, document bucketing (DR-007.8) as the mitigation. | `docs/plans/experiments/record-storage.md`; `results.md` Exp1; [ADR-002](../decisions/ADR-002-record-identifiers.md) revisit trigger. | No (benchmark) — keep Exp1 no-fabrication policy. |
| REC-5 | P1 | RESEARCH | Run **Exp6** (throughput vs core/shard count) before leaning on the "cores add throughput" claim; resolve the ADR-008 runtime-shape and shard↔partition-mapping open questions with a prototype. | `docs/plans/experiments/concurrency.md`; [ADR-008](../decisions/ADR-008-concurrency-model.md) §9; `TASKS.md`. | No (benchmark + prototype). |
| REC-6 | P1 | RESEARCH | Evaluate **one established record format** (e.g. Avro's schema+index or Cap'n Proto zero-copy) as a design reference for ADR-003; document why the bespoke layout is retained or where it borrows. | [ADR-003](../decisions/ADR-003-record-format.md) §Evidence; `docs/inspirations/storage-engine-comparison.md`. | No — decision-support only. |
| REC-7 | P2 | IMPROVE | Reframe positioning: stop presenting "flat-first" as the innovation; state the differentiator as the **combination** (projections + independent plannable indexes + configurable consistency). | [reduntdb-overview.md](../architecture/reduntdb-overview.md) §1–§2; `PLAN.md` §1 framing. | No. |
| REC-8 | P2 | IMPROVE | Adopt standard freshness/lineage vocabulary: Materialize `AS OF`/frontier and MongoDB read/write concern for lag metadata; OpenLineage-style facets for column lineage, instead of bespoke naming/schema. | [projection-engine.md](../architecture/projection-engine.md) §2.2 and §5.3; [ADR-006](../decisions/ADR-006-projection-engine.md). | No. |
| REC-9 | P2 | FIX | Add a per-mode **correctness test**: under every sync mode, a read never observes a projection **reported current while stale**, and an ATOMIC projection update that cannot commit aborts the source. | `projection-engine.md` §5.2; Exp4 designs; future `redunt-projection` tests; `TASKS.md`. | **Yes** — projection atomicity/staleness correctness. |
| REC-10 | P2 | DEFER | Move **query-backed fields** and `QUERY MIMIC` out of Phase 0/1 scope; if large child sets must be served, use a bounded JSON field (category C) or a named query through the ordinary query layer. Track with an Exp5 gate. | `PLAN.md` §14; `TASKS.md`; `DR-006.4` phase status in [projection-engine.md](../architecture/projection-engine.md) §12. | No. |
| REC-11 | P3 | IMPROVE | Frame virtual partitions explicitly as **tablet-style partitioning** (cite ScyllaDB tablets / Yugabyte tablets) and shard-per-core as the ScyllaDB/Seastar model, to avoid implying novelty. | [ADR-007](../decisions/ADR-007-partitioning.md) §Recommendation; [ADR-008](../decisions/ADR-008-concurrency-model.md) §Recommendation. | No. |
| REC-12 | P3 | DEFER (document) | Record distributed transactions as an explicit future **ADOPT Percolator/2PC**, not a design to invent; keep it out of Phase 0/1. Preserve the "no Raft / no 2PC now" boundary. | [transaction-model.md](../architecture/transaction-model.md) TXN-4; `TASKS.md` deferred section. | No. |

**Note on storage-engine replacement:** no recommendation here proposes replacing redb. The
comparative evidence is incomplete (Exp1 is S-tier only; RocksDB was **not** run — see
`results.md`), so per the constraints no engine-swap recommendation is justified. The revisit
trigger remains exactly as ADR-001 states.

---

## 14. Sources

**External — standards and primary research**

- RFC 9562 — *UUIDs* (UUIDv7). https://www.rfc-editor.org/rfc/rfc9562
- Ongaro & Ousterhout — *In Search of an Understandable Consensus Algorithm* (Raft). https://raft.github.io/
- DeCandia et al. — *Dynamo: Amazon's Highly Available Key-value Store* (SOSP 2007). https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Thaler & Ravishankar — *Using Name-Based Mappings to Increase Hit Rates* (rendezvous/HRW). https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- Kleppmann — *How to do distributed locking* (fencing tokens). https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html
- Berenson et al. — *A Critique of ANSI SQL Isolation Levels* (SIGMOD 1995). https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- Kung & Robinson — *On Optimistic Methods for Concurrency Control* (TODS 1981). https://dl.acm.org/doi/10.1145/319566.319567
- McSherry et al. — *Differential Dataflow* (CIDR 2013). https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Gupta & Mumick — *Maintenance of Materialized Views* (IEEE Data Eng. Bull. 1995). https://www.cs.umd.edu/~nick/p/Fast_Enough/mumick.pdf
- O'Neil et al. — *The Log-Structured Merge-Tree (LSM-Tree)* (1996). https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Zhou et al. — *FoundationDB: A Distributed Unbundled Transactional Key-Value Store* (SIGMOD 2021). https://www.foundationdb.org/files/fdb-paper.pdf
- Pavlo et al. — *What's Really New with NewSQL?* (SIGMOD Record 2016). https://dl.acm.org/doi/10.1145/3005729.3005730
- Protobuf — *Encoding* (varint/zigzag). https://protobuf.dev/programming-guides/encoding/

**External — vendor / project documentation**

- Materialize — Arrangements. https://materialize.com/docs/fundamentals/concepts/arrangements/
- Materialize — *Incremental view maintenance*. https://materialize.com/blog/ivm-database-replica/
- FoundationDB — Known limitations. https://apple.github.io/foundationdb/known-limitations.html
- FoundationDB — Developer guide (tuple layer). https://apple.github.io/foundationdb/developer-guide.html
- CockroachDB — Hash-sharded indexes. https://www.cockroachlabs.com/docs/stable/hash-sharded-indexes.html
- PostgreSQL — Index types. https://www.postgresql.org/docs/current/indexes-types.html
- PostgreSQL — MVCC. https://www.postgresql.org/docs/current/mvcc.html
- PostgreSQL — Materialized views. https://www.postgresql.org/docs/current/rules-materializedviews.html
- MongoDB — Limits (incl. 16 MB document). https://www.mongodb.com/docs/manual/reference/limits/
- MongoDB — ObjectId. https://www.mongodb.com/docs/manual/reference/bson-types/#objectid
- MongoDB — `$merge` (on-demand materialized views). https://www.mongodb.com/docs/manual/reference/operator/aggregation/merge/
- MongoDB — Change streams. https://www.mongodb.com/docs/manual/changeStreams/
- Apache Cassandra — Documentation. https://cassandra.apache.org/doc/latest/
- DataStax — Materialized view known limitations. https://docs.datastax.com/en/cql-oss/3.3/cql/cql_using/knownLimitationsMV.html
- Cassandra — Materialized views "experimental" discussion (user@ mailing list archive). https://mail-archive.com/user@cassandra.apache.org/msg54073.html
- ScyllaDB — Shard-per-Core Architecture. https://www.scylladb.com/product/technology/shard-per-core-architecture/
- Seastar — shared-nothing asynchronous framework. https://seastar.io/
- Amazon DynamoDB — Global Secondary Indexes. https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/GSI.html
- OpenLineage — column-level lineage facets. https://openlineage.io/
- Use The Index, Luke — *No Offset* (keyset pagination). https://use-the-index-luke.com/no-offset
- BSON specification. https://bsonspec.org/
- ULID specification. https://github.com/ulid/spec

**Internal — canonical and decision records**

- `docs/plans/architecture/reduntdb-overview.md` (canonical, source of truth)
- `docs/plans/decisions/ADR-001` … `ADR-009`
- `docs/plans/architecture/{data-model,record-format,storage-engine,indexing,transaction-model,projection-engine,query-execution,partitioning,distributed-architecture,replication,recovery,rust-architecture}.md`
- `docs/plans/benchmarks/{results,conclusions,methodology,environment}.md`
- `docs/inspirations/{materialize,mongodb,postgresql,cassandra,scylladb,foundationdb,feature-analysis-matrix,storage-engine-comparison}.md`
- `PLAN.md` (§1, §3, §5, §6, §11, §13, §14, §18)
- `TASKS.md`
