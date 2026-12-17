# ADR-004: Indexing Architecture

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-004 |
| Title | Modular indexing over a canonical order-preserving `IndexKey` |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-001 (storage engine), ADR-002 (identifiers), ADR-003 (record format), ADR-005 (transactions), ADR-006 (projections) |
| Supersedes | — |

## Context / Problem

Records are self-contained, globally identified values that do **not** embed their index
representation (overview principle #11; `data-model.md` §11). Indexes are **independent storage
structures maintained at commit time** (`indexing.md` §2; overview §3.3/§3.4). ReduntDB must
serve, in Phase 0: point lookup by id; equality on a field; range/ordered scans; composite
prefix scans; covering lookups; and ordered pagination. A single generic index penalizes all
workloads (`PLAN.md` §7: "Do not simply implement one generic index").

Two cross-cutting problems must be solved together:

1. **Consistency of meaning** — if the hash index and the ordered index derive their bytes
   differently, an equality probe and a range scan can disagree (false negatives / wrong order).
2. **Scope discipline** — `PLAN.md` §7 lists seventeen index types; §14 forbids implementing
   them all in Phase 0.

## Decision

1. Adopt a **modular `Index` trait** (build, point probe, range/prefix scan, covering iterate,
   maintain-on-commit, rebuild). The core/planner is isolated from a specific index kind.
2. Implement Phase 0 kinds over it: **primary ID index** (ordered, keyed by UUIDv7),
   **`HashIndex`** (equality only), **`OrderedIndex`** (B-tree: range + ordered scan), plus
   **composite** and **covering** indexes as **extensions of `OrderedIndex`**.
3. Define one **canonical, order-preserving `IndexKey`** encoding as the shared contract:
   for indexable values `a`, `b`, `a < b` (natural order) **iff** `encode(a)` is
   byte-lexicographically less than `encode(b)`, and encoding equality coincides with value
   equality (so a hash over the encoded bytes equals the equality probe).
4. Indexes are **independent storage structures updated at commit time**; a record never
   contains its index representation.

```
        ┌──────────────────────── planner / query execution ────────────────────────┐
        │                         (knows only the Index trait)                       │
        └───────────────┬──────────────────────────────┬─────────────────────────────┘
                        │                              │
                ┌───────▼────────┐             ┌───────▼─────────┐
                │  HashIndex     │             │  OrderedIndex    │
                │  equality only │             │  range + prefix  │
                └───────┬────────┘             └───────┬─────────┘
                        │   both encode via the SAME contract
                        ▼                              ▼
        ┌────────────────────────── Canonical IndexKey ──────────────────────────────┐
        │ component = type_tag(1B) || order-preserving payload  ... [terminator]     │
        │ composite order == byte-lexicographic over the concatenation               │
        └──────────────────────────────────┬────────────────────────────────────────┘
                                           ▼
                          ordered KV substrate (ADR-001, redb)
```

## Candidate Approaches Considered

| Decision | Candidates |
|----------|-----------|
| **Key encoding** | (a) per-index ad hoc encoding; (b) delegate to the storage engine's native key type; (c) one canonical order-preserving `IndexKey` owned by ReduntDB |
| **Index structure** | (a) one generic index for everything; (b) per-workload index kinds behind a common trait; (c) a layer/encoding convention with no first-class index objects |
| **Maintenance** | (a) lazy/background (eventually consistent); (b) commit-time inside the record's transaction; (c) delayed-but-transactional index-txn queue |
| **Scope** | (a) implement all 17 types; (b) implement the flat-record core set now, defer the rest |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **IndexKey (c)** | One definition of equality + byte order ⇒ correctness by construction; composites are concatenated components; hash and ordered indexes provably agree; survives an engine swap | Every type needs a codec; a missed type is a latent correctness bug; encode/decode CPU per entry |
| **IndexKey (a)/(b)** | No shared codec to maintain | Silent divergence between hash and ordered meaning — correctness hazard |
| **Structure (b)** | Each access path pays only its own cost; a narrow trait isolates the planner (PostgreSQL access-method precedent); matches `HashIndex`=O(1) vs `OrderedIndex`=O(log n) | More surface to test; the trait must stay narrow |
| **Structure (a)** | Simplest | Forces range-capable structures on equality-only workloads (or the reverse) |
| **Maintenance (b)** | Index and record are **atomically consistent**; a crash cannot leave them divergent; snapshot isolation covers both | **Write amplification**: one update = record version + N index entries + WAL |
| **Maintenance (a)** | Cheapest writes | Forces the query layer to tolerate stale indexes — unacceptable for authoritative source data |
| **Scope (b)** | Focus on highest-frequency, highest-risk paths; proves the trait absorbs future types | Search/geo unsupported until later (an explicit, documented limitation) |

## Performance Implications

- `HashIndex` gives **O(1)** equality; `OrderedIndex` gives **O(log n)** point/range with ordered
  iteration — one size fits neither.
- **Composite prefix scans fall out of byte-lexicographic ordering** (§3.1 of `indexing.md`);
  a leftmost prefix of components is an order-preserving prefix of the key.
- **Covering indexes** can answer a query without fetching the record (index-only scan) — a
  large win on hot reads — at the cost of extra bytes per entry and higher write cost.
- Commit-time maintenance means commit cost scales with the number of maintained indexes `k`
  (record version + `k` index writes + WAL). `PLAN.md` §7.3 requires this to be **measured, not
  assumed**.
- The canonical encoding is **O(bytes)** and cache-friendly, comparable to the key
  serialization any engine already requires.
- All throughput/amplification numbers are **Phase 0 §12 deliverables** and must not be
  fabricated.

## Operational Implications

- **One documented encoding** to test, fuzz, and version; changing it is a **format change**
  requiring an index rebuild.
- A **narrow, stable trait** means adding an index kind is a new implementation, not a core
  change; unsupported types must **fail loudly**, never degrade silently.
- **Index recovery** reuses WAL replay (IDX-6): the IDX-4 atomic commit makes replay idempotent;
  a "verify index vs. primary store" tool and an online rebuild path are required.
- **Online/concurrent creation** (IDX-5) needs a build state machine (building → catch-up →
  published → failed) visible to operators with a safe abort.
- Index count is a **per-table lever**; the system should expose index write cost so operators
  can drop low-value indexes.
- The catalog registers index types **without a core rewrite** (ADR-006 lineage aware).

## Recommendation and Rationale

- **Encoding:** adopt **(c)**, defined once (in `redunt-types`), the sole source of index bytes
  for every kind. This mirrors FoundationDB's order-preserving Tuple Layer and TiDB's encoded
  keys, and it makes hash/ordered consistency **provable** rather than coincidental.
- **Structure:** adopt **(b)**, a modular `Index` trait with the Phase 0 kinds above.
- **Maintenance:** adopt **(b)** commit-time transactional maintenance as the default; permit
  **(a)** only as an explicitly labeled, opt-in *non-transactional* index for derived/analytical
  use — never for constraints such as uniqueness.
- **Composite/covering:** implemented as **`OrderedIndex` extensions**, with an
  **equality-first, then-range, then-sort** component ordering as *planner guidance* (not a
  storage constraint). Composite/covering guidance follows MongoDB ESR and PostgreSQL
  index-only-scan precedent.
- **Scope:** adopt **(b)** — the split in the table below.

### Phase 0 vs. roadmap index types (IDX-7)

| Index type | Phase | Rationale |
|------------|-------|-----------|
| Primary ID lookup | **Phase 0** | Identity access (ADR-002) |
| `HashIndex` (equality) | **Phase 0** | Cheapest equality path; proves the trait |
| `OrderedIndex` (range/prefix) | **Phase 0** | Backbone of scans, sort, pagination |
| Composite index | **Phase 0** | Falls out of ordered keys |
| Covering index | **Phase 0** | Index-only reads; strong read win |
| Partial / filtered index | Phase 0 (stretch) | Low risk; indexes a subset predicate |
| JSON path index | Roadmap | Needs bounded `JSON(n)` semantics (ADR-003) |
| Inverted / full-text index | Roadmap | Different maintain/merge model; needs workload evidence |
| Bitmap index | Roadmap | Low-cardinality analytics; conflicts with versioned OLTP writes |
| Geospatial index | Roadmap | Specialized cell decomposition (S2/geohash); no Phase 0 workload |
| Bloom filters / learned index | Roadmap | Adopt only with measured evidence (Kraska et al. 2018) |

Deferral is a **scope decision**, not a claim these types are unnecessary; each is prioritized
by demonstrated workload need (overview §3.4).

## Confidence Level

- **High** for the structure decision (b) — specified by ADR-004 and validated by PostgreSQL's
  access-method precedent.
- **Medium-High** for the canonical `IndexKey` (c) — the pattern is proven (FoundationDB, TiDB);
  our exact codec is **not yet fuzzed** (an Experiment 2 task).
- **High** for commit-time maintenance as the default (matches FoundationDB/TiKV "index as
  extra transactional KV entries"); **Medium** for the opt-in non-transactional path.
- **High** for the Phase 0/roadmap scope split (matches ADR-004 and `PLAN.md` §14).

## Evidence and References

- `indexing.md` §3–§9 — the full specification this ADR implements (IDX-1…IDX-7).
- `docs/inspirations/foundationdb.md` §2/§4 — order-preserving tuple layer; indexes as additional
  transactional KV entries (Zhou et al., SIGMOD 2021).
- `docs/inspirations/postgresql.md` §4 — access methods; `CREATE INDEX CONCURRENTLY`; index-only
  scans. `docs/inspirations/mongodb.md` §4–§5 — compound/ESR indexes; multi-planner.
- Cache/index structure fundamentals: Lehman & Yao 1981; Selinger 1979 (access-path cost).

## Finality and Revisit Triggers

**Provisional** (Phase 0). Revisit if any of:

- Experiment 2 shows the canonical encoding is slow, ambiguous for a type, or fuzz reveals a
  prefix-collision bug (the tuple-encoding problem).
- Commit-time maintenance write amplification (Experiment 2/3) makes multi-index tables
  impractical; then re-evaluate batching/index-count policy (not the trait).
- A query workload demands an index kind not in the Phase 0 set (promote from roadmap).
- Whether index entries share the record KV keyspace (prefix-partitioned) or use a per-index
  keyspace is decided by Exp.1/Exp.2 and may change the storage layout.
- Statistics/plan-caching costs (Experiment 5) prove the cost-based planner (IDX-8/IDX-9)
  inadequate for Phase 0.

## Consequences

**Positive:** correctness by construction for equality vs. ordering; a small, stable trait that
absorbs future index types without core changes; index-only reads via covering indexes; uniform
catalog/recovery/planner treatment of indexes; a clean, documented Phase 0 scope.

**Negative:** every indexable type needs a codec (a missed type is a latent bug); commit-time
maintenance multiplies write cost with index count; composite ordering must follow the
equality→range→sort discipline or the index is wasted; changing the canonical encoding requires
a full index rebuild.

## References

- Zhou, J. et al. *FoundationDB: A Distributed Unbundled Transactional Key-Value Store.*
  SIGMOD 2021. https://www.foundationdb.org/files/fdb-paper.pdf
- Lehman, P. L., Yao, S. B. *Efficient Locking for Concurrent Operations on B-Trees.* ACM TODS
  1981. https://dl.acm.org/doi/10.1145/319628.319663
- Selinger, P. et al. *Access Path Selection in a Relational Database Management System.*
  SIGMOD 1979. https://dl.acm.org/doi/10.1145/582095.582099
- Kraska, T. et al. *The Case for Learned Index Structures.* SIGMOD 2018.
  https://arxiv.org/abs/1712.01208
- Leis, V. et al. *How Good Are Query Optimizers, Really?* PVLDB 2015.
  http://www.vldb.org/pvldb/vol9/p204-leis.pdf
- PostgreSQL — Index Types. https://www.postgresql.org/docs/current/indexes-types.html
- MongoDB — Indexes. https://www.mongodb.com/docs/manual/indexes/
- ReduntDB canonical overview §3.3, §3.4 — `docs/plans/architecture/reduntdb-overview.md`.
- `PLAN.md` §7 (indexing), §11 (Experiment 2/5), §13 (questions), §14 (constraints).
