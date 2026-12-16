# ReduntDB — Indexing Architecture (ADR-004)

> Phase 0 architecture specification for ReduntDB. Implements **ADR-004** (modular index
> architecture over a canonical order-preserving `IndexKey`) and must stay consistent with
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008) and `PLAN.md` §7, §13.
> Where this document disagrees with the overview, the overview wins (raise a change request).

**Legend.** `[Fact]` = grounded in the overview, `docs/inspirations/*`, or a named source;
`[Assumption]` = believed but not yet validated; `[Recommendation]` = this document's
position. Every decision block follows `PLAN.md` §13 and states **problem, candidates,
advantages, disadvantages, performance implications, operational implications,
recommendation, confidence, and final/provisional status**.

---

## 1. Problem statement

`[Fact]` Records are self-contained, globally identified values (ADR-002 UUIDv7, ADR-003
compact binary format) and do **not** embed their index representation; indexes are separate
structures maintained at commit time (principle #11, ADR-004). ReduntDB must provide fast
point and range access over records with no foreign keys, normalization, or JOIN-heavy plans
(canonical §1).

The access patterns the indexing subsystem must serve in Phase 0 are:

| # | Access pattern | Primary tool |
|---|----------------|--------------|
| 1 | Point lookup by record id | Primary ID index |
| 2 | Equality on one non-id field | `HashIndex` |
| 3 | Range / ordered scan on a field | `OrderedIndex` |
| 4 | Composite prefix scan (leftmost prefix) | `OrderedIndex` extension |
| 5 | Covering lookup (answer without the record) | `OrderedIndex` extension |
| 6 | Ordered scan for pagination / keyset cursor | `OrderedIndex` |

`[Fact]` Non-goals for Phase 0: full-text, inverted, geospatial, bitmap, and learned
indexes are roadmap items (§9). `PLAN.md` §14 forbids "implement every index type" in
Phase 0.

## 2. Canonical design principles

`[Fact]` The following are fixed by the overview and are not re-litigated here:

1. Indexes are **independent storage structures**; the logical record model is independent of
   the index layer and the storage substrate (ADR-001, ADR-004).
2. A **modular `Index` trait** abstracts implementations; the core does not special-case a kind.
3. Phase 0 kinds: **primary ID lookup, `HashIndex` (equality), `OrderedIndex`** (B-tree range +
   composite prefix scans); **composite/covering** extend the ordered index (overview §3.4).
4. One **canonical, order-preserving `IndexKey`** is the shared contract so hash equality and
   ordered comparison agree (§3).
5. Indexes are **maintained at commit time** (overview §3.3).
6. `[Fact]` redb (ADR-001) supplies the ordered KV primitive; index entries are ordered KV
   pairs above it, and the index layer must not leak engine-specific behavior.

## 3. Decision IDX-1 — Canonical order-preserving `IndexKey` encoding

- **Problem.** Multiple index kinds must agree on what "the same key" and "in order" mean.
  If the hash index and the ordered index derive their bytes differently, an equality probe
  and a range scan can disagree (false negatives, wrong sort order), producing incorrect
  results.
- **Candidates.**
  (a) Per-index ad hoc encoding — each index chooses its own bytes.
  (b) Delegating encoding to the storage engine's native key type.
  (c) A single canonical, order-preserving `IndexKey` encoding owned by ReduntDB.
- **Advantages.** (c) One definition of key equality and byte ordering ⇒ correctness by
  construction; composite keys are concatenated components; hash and ordered indexes are
  provably consistent; the encoding survives an engine swap (ADR-001). `[Fact]` Mirrors
  FoundationDB's order-preserving Tuple Layer (`docs/inspirations/foundationdb.md` §2).
- **Disadvantages.** (c) Every indexable type needs a codec; a missed type is a latent
  correctness bug, and encoding/decoding adds CPU per entry. (a)/(b) risk silent divergence.
- **Performance implications.** `[Assumption]` Encoding/decoding is O(bytes) and cache-friendly,
  comparable to the KV key serialization any engine already requires; ascending/descending and
  null handling are decided once to avoid per-lookup branching.
- **Operational implications.** Positive: one documented encoding to test, fuzz, and
  version. Negative: changing the encoding is a format change requiring index rebuild (§7).
- **Recommendation.** Adopt **(c)**. Define the encoding once, in `redunt-types`, and make
  it the sole source of index bytes for every index kind.
- **Confidence.** Medium-High. `[Fact]` The pattern is proven (FoundationDB, TiDB encoded
  keys); `[Assumption]` our exact codec is not yet fuzzed (a Phase 0 §11 Exp.2 task).
- **Status.** **Provisional** (Phase 0) — subject to the Exp.2 encode/decode evidence.

### 3.1 Encoding contract

`[Recommendation]` The contract: **for indexable values `a`, `b`, `a < b` (natural order) iff
`encode(a)` is byte-lexicographically less than `encode(b)`.** Encoding equality must coincide
with value equality, so a hash over the encoded bytes equals the equality probe.

```
IndexKey (composite) = [ component_1 ][ component_2 ] ... [ component_n ] [ terminator ]

  component = type_tag (1 byte) || order-preserving payload

  Composite ordering is plain byte-lexicographic over the concatenation, so a
  leftmost prefix of components is an order-preserving prefix of the key.
```

`[Recommendation]` Per-type encoding rules (diagrammatic; no code):

| Component type | Order-preserving rule |
|----------------|-----------------------|
| Null | Dedicated low type tag; sorts **before** all values (configurable last) |
| Boolean / integer | Big-endian; signed uses a sign-bit flip so negatives sort first |
| Floating point | IEEE-754 total-order transform (sign + exponent/mantissa flip) |
| Decimal | Fixed-scale scaled integer |
| String / bytes | Raw bytes (UTF-8 compares in code-point order); escaped/terminated length |
| UUIDv7 | 16 raw bytes, big-endian — already time-ordered (ADR-002) |
| Timestamp | Fixed-width big-endian integer of a canonical epoch unit |
| Descending modifier | Invert payload bytes (bitwise complement) to reverse natural order |

`[Fact]` `[Recommendation]` Prefix/sentinel bytes must ensure **no encoded key is a strict
prefix of a longer key in a way that corrupts ordering** (the tuple-encoding problem); a
terminator per component prevents prefix-scan collisions.

## 4. Decision IDX-2 — Modular `Index` trait and Phase 0 index kinds

- **Problem.** The engine must support several access shapes without a monolithic index that
  penalizes all workloads, and without the planner knowing implementation details.
- **Candidates.**
  (a) One generic index (e.g. a single B-tree for everything).
  (b) Per-workload specialized index types behind a common trait.
  (c) A layer/encoding convention with no first-class index objects (FoundationDB/TiKV style).
- **Advantages.** (b) Each access path pays only its own cost; a small, stable trait (build,
  point probe, range/prefix scan, covering iterate, maintain-on-commit, rebuild) isolates the
  planner from internals and matches PostgreSQL's access-method precedent
  (`docs/inspirations/postgresql.md` §4). (c) makes indexes a hand-rolled application concern.
- **Disadvantages.** (b) More surface to test; the trait must stay narrow. (a) forces
  range-capable structures onto equality-only workloads, or the reverse.
- **Performance implications.** `[Assumption]` `HashIndex` gives O(1) equality; `OrderedIndex`
  gives O(log n) point/range with ordered iteration; one size fits neither.
- **Operational implications.** A narrow trait is a stable contract; adding a kind is a new
  implementation, not a core change. Indexes are first-class, so catalog, planner, and
  recovery manage them uniformly (unlike FDB/TiKV layer conventions).
- **Recommendation.** Adopt **(b)**: a modular `Index` trait with the Phase 0 kinds below.
- **Confidence.** High. `[Fact]` Specified by ADR-004; validated by PostgreSQL access methods.
- **Status.** **Provisional** (Phase 0); the trait's exact method set is finalized by Exp.2.

| Kind | Structure | Serves | Notes |
|------|-----------|--------|-------|
| Primary ID index | Ordered index keyed by UUIDv7 | Point lookup by id; ordered id scans | The id order is time-correlated (ADR-002) |
| `HashIndex` | Hash table over canonical key bytes | Equality only | No range; cheapest equality maintain cost |
| `OrderedIndex` | B-tree over canonical key bytes | Range, ordered scan, prefix scan | Composite / covering built on it |
| Composite index | `OrderedIndex` with multi-component key | Equality + range on leading components | Leftmost-prefix rule (§5) |
| Covering index | `OrderedIndex` whose value carries columns | Index-only answers | Avoids fetching the record |

## 5. Decision IDX-3 — Composite and covering indexes as ordered-index extensions

- **Problem.** Queries often filter on several fields and/or need only a few columns; separate
  single-field indexes force index intersection or extra record fetches.
- **Candidates.** (a) Composite/covering indexes as a **separate index class**. (b) **Extensions
  of `OrderedIndex`**: a composite index is a multi-component ordered key; a covering index
  stores extra columns as the index value.
- **Advantages.** (b) Reuses one well-tested structure; composite prefix scans fall out of
  byte-lexicographic ordering (§3.1); covering makes a lookup an index-only scan, saving a
  record fetch and decode. `[Fact]` MongoDB compound-index ESR guidance and PostgreSQL
  covering/index-only scans are precedents.
- **Disadvantages.** (b) Composite ordering must follow an **equality → range → sort**
  discipline or the index is wasted; covering indexes enlarge the index and raise write cost.
- **Performance implications.** Covering can eliminate the record fetch entirely (large win on
  hot reads); a mis-ordered composite key yields no usable prefix; each covering column adds
  bytes to every entry.
- **Operational implications.** Composite/covering definitions must be documented with their
  intended query shapes; the planner applies field-order rules (§10); rebuild cost grows with
  index width.
- **Recommendation.** Adopt **(b)** with an **equality-first, then-range, then-sort** component
  ordering as planner guidance (not a storage constraint).
- **Confidence.** Medium-High. `[Fact]` Structure is proven; `[Assumption]` ordering heuristic
  tuned per workload in Exp.2.
- **Status.** **Provisional** (Phase 0).

## 6. Decision IDX-4 — Index maintenance at commit time; write amplification

- **Problem.** Every indexed change must keep the index consistent with the record **and** not
  silently destroy write throughput. `PLAN.md` §7.3: an index that speeds reads but kills
  writes "may not be worthwhile."
- **Candidates.** (a) Lazy/background updates (eventually consistent indexes). (b) **Commit-time
  update inside the same transaction as the record write.** (c) Delayed-but-transactional
  (a distinct index-txn queue with its own durability).
- **Advantages.** (b) Index and record stay **atomically consistent** — a crash cannot leave
  them divergent, and snapshot isolation covers both. `[Fact]` Matches FoundationDB/TiKV's
  "index as additional transactional KV entries" (`docs/inspirations/foundationdb.md` §4,
  `docs/inspirations/tikv.md` §4). (a) is cheapest to write but forces the query layer to tolerate
  stale indexes — unacceptable for canonical source data.
- **Disadvantages.** (b) **Write amplification**: one update becomes the record version + N
  index entries + WAL (PostgreSQL's "UPDATE = new version + all indexes" warning). (c)
  reintroduces eventual index inconsistency.
- **Performance implications.** `[Assumption]` With `k` indexes, commit cost scales with `k`
  extra ordered-KV writes plus WAL frames; the planner must weigh read benefit against this.
  `[Fact]` Write amplification must be measured (§7.3, §12), not assumed.
- **Operational implications.** Index count is a per-table lever; the system must expose index
  write cost so operators can drop low-value indexes. WAL volume includes these mutations.
- **Recommendation.** Adopt **(b)** commit-time transactional maintenance as the default;
  permit **(a)** only as an explicitly labeled, opt-in "non-transactional index" for derived
  or analytical use, never for constraints (e.g. uniqueness).
- **Confidence.** High for the default; Medium for the opt-in path.
- **Status.** **Provisional** (Phase 0) pending Exp.2/Exp.3 amplification numbers.

```
Commit path (atomic):  record version + index-delta(es) + commit marker
     ->  WAL  ->  durable commit  ->  applied to the record store and each affected Index
```

## 7. Decision IDX-5 — Index creation, rebuild, and concurrent/online creation

- **Problem.** Creating or rebuilding an index over a large, live table must not force a full
  write outage, and the result must be exactly consistent with the table at a known point.
- **Candidates.** (a) Block writes; build in one pass; unblock. (b) **Online/concurrent build**:
  scan a snapshot while buffering concurrent changes, then apply the buffered changes and
  publish atomically. (c) Background build with no consistency claim.
- **Advantages.** (b) Keeps the table writable; the final catch-up makes the index consistent
  with a committed snapshot. `[Fact]` PostgreSQL's `CREATE INDEX CONCURRENTLY` and MongoDB
  background builds establish the pattern; `PLAN.md` §7.3 lists "concurrent index creation".
- **Disadvantages.** (b) Must track and replay changes since scan start; extra storage during
  the build; can fail and must be retried/cleaned up.
- **Performance implications.** Build I/O competes with foreground traffic; buffering changes
  adds memory/disk during the build window.
- **Operational implications.** Needs a build state machine (building → catch-up → published →
  failed) visible to operators, plus a safe abort for a partial build.
- **Recommendation.** Adopt **(b)** as the target; ship **(a)** first behind the same state
  machine so it upgrades without a schema change. `[Assumption]` Phase 0 prototypes (b).
- **Confidence.** Medium. `[Fact]` Pattern is well-established; `[Assumption]` crash-safe
  catch-up needs its own test.
- **Status.** **Provisional** (Phase 0 for (a); (b) validated at prototype scale).

## 8. Decision IDX-6 — Index recovery

- **Problem.** After a crash, the index must match the recovered record set: no phantom or
  missing entries, and no reliance on the index having reached disk.
- **Candidates.** (a) Index entries are WAL'd and replayed like data. (b) Index rebuilt from the
  primary store after crash. (c) Index flushed independently and trusted (non-durable).
- **Advantages.** (a) Recovery is the same mechanism as data recovery — no separate index path;
  the IDX-4 atomic commit makes replay idempotent. (b) trades recovery time for simplicity and
  is a fallback if an index is corrupt. (c) risks divergence.
- **Disadvantages.** (a) More WAL volume and replay duration. (b) Rebuild time grows with table
  size, unbounded for large tables.
- **Performance implications.** `[Assumption]` Replay time scales with total indexed writes,
  motivating checkpoints that bound replay (redb checkpoints; canonical §3.1).
- **Operational implications.** Need a "verify index vs primary store" tool; a corrupted index
  must be droppable and rebuildable online (§7).
- **Recommendation.** Adopt **(a)** as default, **(b)** as an explicit repair tool; reject (c).
- **Confidence.** High. `[Fact]` Standard WAL-replay recovery; matches ADR-005.
- **Status.** **Provisional** (Phase 0).

## 9. Decision IDX-7 — Phase 0 vs roadmap index types

- **Problem.** `PLAN.md` §7 lists seventeen index types; implementing all violates §14. Which
  are in, which are deferred, and why?
- **Candidates.** (a) Implement all. (b) Implement the flat-record core set now; defer
  specialized types behind the `Index` trait.
- **Advantages.** (b) Focuses Phase 0 on the highest-risk, highest-frequency paths and proves
  the trait can absorb future types without core changes.
- **Disadvantages.** (b) Search/geo workloads are unsupported until later — an explicit,
  documented limitation, not a silent gap.
- **Performance implications.** The Phase 0 set covers the dominant OLTP access shapes;
  text/geo workloads are out of scope rather than badly served.
- **Operational implications.** The catalog must register new index types without a core
  rewrite; unsupported types must fail loudly, not degrade silently.
- **Recommendation.** Adopt **(b)** with the split below.
- **Confidence.** High. `[Fact]` Matches ADR-004 and §14.
- **Status.** **Provisional** (Phase 0).

| Index type | Phase | Rationale |
|------------|-------|-----------|
| Primary ID lookup | **Phase 0** | Needed for identity access (ADR-002) |
| `HashIndex` (equality) | **Phase 0** | Cheapest equality path; proves the trait |
| `OrderedIndex` (range/prefix) | **Phase 0** | Backbone of scans, sort, pagination |
| Composite index | **Phase 0** | Falls out of ordered keys (§5) |
| Covering index | **Phase 0** | Index-only reads; strong read win (§5) |
| Partial / filtered index | Phase 0 (stretch) | Small win, low risk; indexes a subset predicate |
| JSON path index | Roadmap | Depends on bounded `JSON(n)` field semantics (ADR-003) |
| Inverted index | Roadmap | Different maintain/merge model; needs workload evidence (§1 non-goal) |
| Full-text index | Roadmap | Tokenizer/ranking subsystem is a project of its own |
| Bitmap index | Roadmap | Best for low-cardinality analytics; conflicts with versioned OLTP writes |
| Geospatial index | Roadmap | Cell decomposition (S2/geohash) is specialized; no Phase 0 workload |
| Bloom filters | Roadmap | Point-read accelerator; measure before adding |
| Learned index | Roadmap | Research-stage; adopt only with measured evidence (Kraska et al. 2018) |

`[Recommendation]` Deferral is a **scope decision**, not a claim these are unnecessary; each is
prioritized by demonstrated workload need (canonical §3.4).

## 10. Cost-based query optimization inputs

- **Problem.** `PLAN.md` §7.2 requires the planner to choose indexes and execution paths
  cheaply and correctly, over flat records and projections, without JOIN-heavy plans.
- **Candidates.** (a) Rule-based only. (b) **Cost-based** using statistics + heuristics.
  (c) Plan racing (run candidates, keep the cheapest).
- **Advantages.** (b) Adapts to selectivity/cardinality and scales to many candidate indexes;
  (c) avoids modeling error but pays trial cost; (a) mis-plans on skewed data.
- **Disadvantages.** (b) Needs statistics and has estimation error (Leis et al. 2015); (c) adds
  latency per novel query shape.
- **Performance implications.** Good index choice changes a query by orders of magnitude; a bad
  one (correlated columns, stale stats) is the classic PostgreSQL planner pitfall.
- **Operational implications.** Statistics collection runs as background work; plan caches must
  invalidate on schema/index/statistics change.
- **Recommendation.** Adopt **(b)** with **plan racing (c) as a tie-breaker** for ambiguous
  shapes (MongoDB's multi-planner, `docs/inspirations/mongodb.md` §4).
- **Confidence.** Medium. `[Fact]` Building blocks are standard; `[Assumption]` Phase 0 adequacy
  is unmeasured.
- **Status.** **Provisional** (Phase 0).

### IDX-8 — Planner inputs required in Phase 0

| Input | What the planner consumes | How it is produced |
|-------|---------------------------|--------------------|
| Cardinality estimation | Estimated qualifying record count | Statistics per column/index |
| Selectivity | Fraction of rows a predicate matches | Histograms / counts from `HashIndex`/value stats |
| Statistics collection | Rows, distinct values, min/max, null fraction | Background scan on build and after large deltas |
| Index intersection | Candidate index set for an AND/OR predicate | Per-predicate index lookup, then combine |
| Predicate pushdown | Move filters to the scan/index level | Convert predicate to index-key prefix/range when possible |
| Projection pruning | Read only referenced columns | Field-id set stored in the record header (ADR-003) |
| Plan caching | Reuse a plan for a repeated query shape | Cache keyed by normalized query shape; invalidate on change |

### IDX-9 — Planner must understand projection lineage and query-backed fields

`[Fact]` Projections are first-class, independently indexed read models (ADR-006, canonical
§3.3) whose columns originate from source columns through defined lineage (`PLAN.md` §5.2);
query-backed fields (`QUERY MIMIC`) are **compiled query definitions**, not materialized rows.

- **Problem.** The planner must not treat such a field as an opaque column: it must map the
  field to the underlying source index and know whether the field is stored, computed (with a
  freshness contract), or an on-demand sub-query.
- **Recommendation.** The catalog exposes per field: **lineage** (source table/column,
  transformation, schema version), **materialization state** (stored/computed/query-backed),
  and the **index set** on the underlying source. For a `QUERY MIMIC` field the planner
  rewrites the reference into an indexed source-table query with filter, sort, keyset
  pagination, and limits (see `query-execution.md`).
- **Confidence.** Medium-High (design); planner wiring is a Phase 0 Exp.5 target.
- **Status.** **Provisional** (Phase 0).

## 11. Open questions (provisional items)

- `[Assumption]` Statistics retention/refresh triggers are unset, and collection cost on a
  large, hot table is unmeasured (§7.2, §12).
- `[Assumption]` Whether index entries share the record KV keyspace (prefix-partitioned) or use
  a per-index keyspace — decided by Exp.1/Exp.2; wide-key compression deferred until measured.

## 12. References

- ReduntDB `reduntdb-overview.md` (ADR-001..008; canonical) and `docs/inspirations/`:
  `foundationdb.md` (§2 layer, §4 indexes), `tikv.md` (§4), `postgresql.md` (§4), `mongodb.md` (§4).
- Selinger, P. et al. *Access Path Selection in a Relational Database Management System.* SIGMOD 1979.
- Graefe, G. *The Cascades Framework for Query Optimization.* IEEE Data Eng. Bull. 1995.
- Lehman, P. L., Yao, S. B. *Efficient Locking for Concurrent Operations on B-Trees.* ACM TODS 1981.
- Kraska, T. et al. *The Case for Learned Index Structures.* SIGMOD 2018. https://arxiv.org/abs/1712.01208
- Bloom, B. *Space/Time Trade-offs in Hash Coding with Allowable Errors.* CACM 1970.
- Zobel, J., Moffat, A. *Inverted Files for Text Search Engines.* ACM Computing Surveys 2006.
- Manning, C. et al. *Introduction to Information Retrieval.* Cambridge, 2008. https://nlp.stanford.edu/IR-book/
- PostgreSQL — Index Types. https://www.postgresql.org/docs/current/indexes-types.html
- MongoDB — Indexes. https://www.mongodb.com/docs/manual/indexes/
- Zhou, J. et al. *FoundationDB: A Distributed Unbundled Transactional KV Store.* SIGMOD 2021.
  https://www.foundationdb.org/files/fdb-paper.pdf
