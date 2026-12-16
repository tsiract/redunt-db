# FerretDB — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0, requested by `PLAN.md` §3.8. This
> document must stay consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> FerretDB is **not** a storage-engine or data-model reference for ReduntDB. It is
> included because it is the clearest real-world study of a **protocol-compatibility
> layer**: a proxy that speaks another database's wire protocol while persisting to a
> completely different engine. The central question for ReduntDB: *should we ever pursue
> MongoDB/SQL wire compatibility, and what does such a layer actually cost?*

---

## 1. What problem it solves

FerretDB is an open-source **MongoDB-compatible database** implemented as a **proxy over
PostgreSQL** (and, in recent releases, over a backend based on the open-sourced
**DocumentDB** PostgreSQL extension). It accepts the **MongoDB wire protocol** and
MongoDB Query Language (MQL) from ordinary MongoDB drivers, but stores documents in
PostgreSQL rather than in MongoDB's own engine.

The problems it addresses:

- **Drop-in compatibility without MongoDB.** Applications already written against the
  MongoDB drivers/API can point at FerretDB unchanged, while the durable data lives in
  the mature, well-understood, liberally-licensed PostgreSQL.
- **License/operational flexibility.** It was motivated in part by offering an
  open-source, PostgreSQL-backed alternative to MongoDB's licensing model and to the
  proliferation of MongoDB-compatible managed services.
- **Reuse of an existing, battle-tested substrate** (PostgreSQL: replication, backups,
  transactions, tooling) instead of building a storage engine.

For ReduntDB the lesson is structural, not about MongoDB: **compatibility is a separate
product built on top of an engine, with its own costs and its own failure modes.**

---

## 2. Fundamental data model

- **FerretDB has no data model of its own.** It *inherits* MongoDB's: databases,
  collections, and BSON documents (`_id` primary key, nested subdocuments, arrays). It
  *presents* that model while storing it in a relational backend.
- **Physical representation is relational.** A collection is mapped to a PostgreSQL table;
  each document is stored as a row whose document body is a **JSONB** (or DocumentDB
  extension) column, keyed by the document `_id`. Indexes declared via MongoDB commands
  are created as PostgreSQL indexes over the JSONB structure or over generated columns.
- **Therefore there are two models to reconcile**:
  - the **presented model** (schemaless, ordered BSON documents, dynamic types,
    positional array update operators, flexible field ordering), and
  - the **stored model** (typed SQL rows, JSONB semantics, fixed column/storage rules).
- **The impedance mismatch between these two models is the whole game.** MongoDB's
  BSON/JSON type system, field ordering, numeric-type coercion, array/positional
  semantics, and null/missing distinctions do not map 1:1 to SQL/JSONB, so translation
  must frequently *emulate* rather than *translate*.

This is the opposite of ReduntDB's approach (ADR-003): ReduntDB defines **one** compact
binary record format on purpose, and does not maintain a second, foreign, presented model.

---

## 3. Physical storage architecture

- **Stateless proxy in front of a durable backend.** FerretDB holds **no durable state of
  its own**; the backend (PostgreSQL/DocumentDB) owns durability, transactions, indexes,
  and HA. A FerretDB instance can be replaced or replicated freely.
- **Layers:**
  1. **Wire layer** — accepts MongoDB driver connections (protocol `OP_MSG`) and decodes
     BSON requests.
  2. **Command handler** — dispatches MongoDB commands (`find`, `insert`, `update`,
     `delete`, `aggregate`, `count`, `createIndexes`, …).
  3. **Query translator** — converts MQL predicate/operator expressions and (parts of)
     the aggregation pipeline into SQL.
  4. **Backend adapter** — a pluggable interface to the storage backend (PostgreSQL,
     SQLite, DocumentDB-based), executed over a connection pool.
- **Scaling model** = scale the proxy horizontally (add stateless instances) and scale the
  PostgreSQL backend by its own means. FerretDB itself contributes no distribution.
- **No storage engine, no WAL, no MVCC of its own** — all of that is delegated. This is
  the architectural inverse of ReduntDB, which *is* the storage engine (ADR-001/005).

---

## 4. Indexing architecture

- **Indexes are the backend's indexes.** `createIndexes` in MQL is translated into
  PostgreSQL `CREATE INDEX` (over JSONB expressions / generated columns). Index semantics
  come from PostgreSQL, not MongoDB.
- **Partial compatibility of index features.** Some MongoDB index options (e.g. specific
  collations, certain sparse/partial semantics, text/geo specifics) map imperfectly or not
  at all onto the backend, so behavior can differ subtly.
- **Planner is the backend's planner.** There is no FerretDB cost model; query plans are
  PostgreSQL's, applied to translated SQL. So "indexing behavior" is really "how well the
  translation lets PostgreSQL plan." Poor translations produce sequential scans.
- **ReduntDB contrast:** ReduntDB owns its index subsystem as independent structures with
  a canonical `IndexKey` (ADR-004). FerretDB shows the cost of *not* owning indexes: you
  can only expose the subset the backend supports.

---

## 5. Transaction guarantees

- **Delegated to the backend.** FerretDB does not implement transactions; it relies on the
  backend's transactional guarantees. With PostgreSQL this means the backend's isolation
  level applies to translated statements.
- **Session/semantic gaps.** MongoDB multi-document transactions and session semantics
  are only partially representable over a relational backend, so not all MongoDB
  transactional behavior is available or behaves identically.
- **The important structural point:** ReduntDB must own its transactional guarantees
  explicitly (ADR-005) and state them precisely (PLAN.md §11 Exp.3). A compatibility proxy
  that inherits another engine's transactions **cannot promise more than that engine
  provides** and will silently diverge from the emulated system's documented behavior.

---

## 6. Concurrency model

- **Concurrency is the backend's concurrency.** FerretDB handles many client connections
  (typically an async/goroutine-per-connection server, mirroring the driver's connection
  pool), and each command becomes a backend query executed against the connection pool.
  Parallelism and locking semantics are PostgreSQL's.
- **Statelessness simplifies the proxy** (no shared mutable data in FerretDB) but
  concentrates all contention in the backend.
- **ReduntDB contrast:** ADR-008 puts execution ownership (shard-per-core, shared-nothing)
  *inside* the engine. FerretDB defers all of that to PostgreSQL — fine for a proxy,
  irrelevant to a database that *is* the engine.

---

## 7. Distribution and replication model

- **FerretDB itself does not distribute.** It is a stateless layer; horizontal scale is
  "more proxies," and durable distribution/replication is whatever the backend offers
  (PostgreSQL streaming replication, or the backend cluster's topology).
- **Connection routing** is external (a load balancer in front of the proxies).
- **ReduntDB contrast (ADR-007):** ReduntDB must own virtual partitions, the partition map,
  ownership epochs, and per-partition Raft. A proxy architecture offers no such mechanism —
  it simply borrows the backend's. This is precisely what ReduntDB must not do for its
  core semantics.

---

## 8. Consistency model

- **Whatever the backend provides.** FerretDB surfaces the backend's consistency,
  translated through the MQL semantics. There is no independent consistency model.
- **Behavioral drift risk.** Because MQL semantics (e.g. read concern, causal sessions,
  change streams, write concern) are emulated on a system that never had them, clients can
  observe **subtly different behavior** from real MongoDB even when commands "succeed."
- **ReduntDB lesson:** consistency must be a **first-class, explicitly documented
  contract** owned by ReduntDB (overview §3.3, ADR-006's "never silently stale"). An
  emulation layer makes such contracts fuzzy and hard to reason about.

---

## 9. Known performance bottlenecks

- **Translation overhead.** Every request is parsed, validated, and rewritten from BSON/MQL
  into SQL; non-trivial predicates and aggregation stages cost CPU on the proxy.
- **Impedance-mismatch emulation.** Features without a direct SQL equivalent are emulated
  (often by fetching rows and post-processing), which can be far slower than a native
  implementation.
- **You cannot beat the backend.** Performance is bounded by PostgreSQL + the JSONB
  representation; JSONB document storage has its own read/write costs, and the SQL planner
  may not see the intent behind a translated query.
- **Feature-gap cliffs.** Unsupported operators/commands either error or require fallback
  paths whose performance characteristics differ sharply from the original.
- **Cross-cutting `_id`/index semantics.** Points where BSON semantics don't map cleanly
  force either incorrect results or extra work.

---

## 10. Concepts ReduntDB should ADOPT (and why)

- **"Compatibility is an adapter, not the engine."** FerretDB cleanly separates the
  *presented protocol* from the *storage engine*. If ReduntDB ever offers a MongoDB/SQL
  wire surface, it should be a **thin, optional adapter** over the native engine — never
  the core design.
- **Stateless front-ends over a durable core.** A stateless query/coordinator tier in front
  of the durable shard-per-core data plane is a sound deployment shape (matches ReduntDB's
  control-plane/data-plane split, ADR-007).
- **Pluggable backend abstraction.** FerretDB's backend-adapter interface validates
  ReduntDB's `StorageEngine` boundary (ADR-001) — a clean seam between logical model and
  physical substrate.
- **Reuse the ecosystem's drivers through a documented protocol.** The *value* FerretDB
  proves is real: a standalone, well-specified protocol lowers adoption friction. ReduntDB
  could offer one — but only after the engine's own guarantees exist.
- **Honest documentation of the supported subset.** FerretDB must document which MongoDB
  features work. ReduntDB should likewise document exactly which guarantees and features
  exist (PLAN.md §11: never over-claim), especially if it ever ships a compatibility mode.

---

## 11. Concepts ReduntDB should AVOID (and why)

- **Pursuing wire-protocol compatibility as a Phase 0 goal.** It is a large, open-ended
  surface that chases another system's semantics forever. ReduntDB's differentiator is
  flat records + first-class projections (ADR-006), not being a MongoDB drop-in.
- **Maintaining two data models (a presented one and a stored one).** The impedance
  mismatch is the source of most of FerretDB's complexity and drift. ReduntDB should define
  **one** compact record format (ADR-003) and not carry a second model for compatibility.
- **Delegating durability, transactions, and distribution to a foreign backend.** Fine for
  a proxy, fatal for a database that must own its ACID guarantees (ADR-005) and its
  partitioning/replication (ADR-007).
- **Emulating semantics you do not natively have.** Emulated read concern, causal sessions,
  etc., produce subtle divergence; ReduntDB should expose only contracts it actually
  implements and can prove.
- **Adding a translation layer to the hot path.** Parsing/rewriting every request adds
  latency and CPU that a native protocol avoids; ReduntDB should keep its native path lean
  (ADR-008: no unnecessary abstraction/copying).
- **Treating "it passes the driver's tests" as correctness.** A compatibility layer can
  pass basic tests while diverging on corner cases; ReduntDB must ground correctness in its
  own precise, tested guarantees, not in surface-level conformance.

---

## Feature-by-feature analysis

| Mechanism | What it is | Verdict | Rationale for ReduntDB |
|-----------|------------|---------|------------------------|
| MongoDB wire-protocol compatibility proxy over PostgreSQL | A gateway that speaks MQL/BSON but stores documents in a relational backend | **Adapt (later, optional)** | Valuable as a *future, thin, optional adapter*, not as the engine design. ReduntDB's core is flat records + projections (ADR-006), not MongoDB emulation. |
| Query translation (MQL → SQL) | Rewriting queries/aggregation into SQL | **Avoid (as a core mechanism)** | A translation layer on the hot path adds cost and drift; ReduntDB should execute natively (ADR-008) and, if needed, adapt at the edges. |
| Stateless proxy architecture | No durable state in the proxy; backend owns durability | **Adapt** | Validate the stateless-front-end + durable-core split; ReduntDB keeps control-plane/stateless coordination separate from the durable data plane (ADR-007). |
| Backend adapter interface | Pluggable PostgreSQL/SQLite/DocumentDB backends | **Adopt (already)** | Mirrors ADR-001's `StorageEngine` trait; confirms a clean logical/physical seam. |
| Delegating transactions/durability/distribution to the backend | FerretDB owns none of these | **Avoid** | ReduntDB must own ACID (ADR-005) and partitioning/replication (ADR-007); delegation would cede its core guarantees. |
| Role as a "protocol compatibility" reference | Proof that a compatibility layer is a separable product | **Adopt (as a lesson)** | Treat compatibility as an always-optional, clearly-scoped adapter — never the foundation — and document the supported subset honestly. |

---

## Implications for ReduntDB

- **Positioning / scope (overview §4):** FerretDB is evidence that a compatibility layer
  is a **whole separate product**, not a feature. ReduntDB should keep Phase 0 focused on
  the engine; any MongoDB/SQL compatibility is a possible *future adapter* and must not
  contaminate the core model.
- **ADR-001 (Storage):** FerretDB's backend-adapter abstraction independently validates
  the `StorageEngine` trait as the right seam between logical model and physical substrate.
- **ADR-003 (Record format):** FerretDB's central pain — two models, one presented and one
  stored — argues strongly for ReduntDB's single, compact binary record format with no
  second model to reconcile.
- **ADR-005 (Transactions) / ADR-007 (Partitioning):** A proxy that inherits the backend's
  transactions and distribution cannot own its guarantees. ReduntDB must own ACID and
  partitioning/replication itself.
- **ADR-008 (Concurrency):** A translation layer on the request path is exactly the
  overhead ADR-008 tells us to avoid; keep the native execution path synchronous and lean.
- **ADR-006 (Projection engine):** The strongest reason to avoid compatibility-as-core:
  ReduntDB's differentiator (persistent, incrementally maintained, lag-reported
  projections) needs a native engine that understands its own change semantics — something
  no wire-compatibility shim over a foreign engine can provide.

---

## References

- FerretDB documentation (official): https://docs.ferretdb.io/
- FerretDB project overview / architecture: https://www.ferretdb.com/
- FerretDB source repository: https://github.com/FerretDB/FerretDB
- MongoDB wire protocol (`OP_MSG`): https://www.mongodb.com/docs/manual/reference/mongodb-wire-protocol/
- MongoDB Query Language / aggregation reference: https://www.mongodb.com/docs/manual/aggregation/
- DocumentDB (open-source PostgreSQL extension used as a FerretDB backend):
  https://github.com/documentdb/documentdb
- PostgreSQL JSONB and indexing: https://www.postgresql.org/docs/current/datatype-json.html ,
  https://www.postgresql.org/docs/current/indexes.html
