# ReduntDB — Data Model

> Status: Phase 0 — documentation. This document specifies the **logical** ReduntDB data
> model. It must remain consistent with the canonical decisions in
> `docs/plans/architecture/reduntdb-overview.md` (§1–§3, principles 1–15) and with `PLAN.md` §4.
> Where this document disagrees with the overview, the overview wins and the disagreement
> must be raised as a change request. The physical byte encoding is specified separately in
> `record-format.md`; this file deliberately stops at the logical layer.

## 1. Purpose and scope

This document answers: *what is a record, what values can a field hold, how do schemas
evolve, and how are identity and physical placement kept separate?* It does **not** define
the on-disk byte layout (see `record-format.md`), the index structures (see ADR-004 /
`indexing.md`), or the transaction semantics (see ADR-005 / `transaction-model.md`).

The model is intentionally **flat-first**: it is not organized around relational tables,
foreign keys, or JOINs as the foundation. Relational-like capabilities (filtering, sorting,
aggregation, transactions) still exist — but on top of independent records, not as the
organizing principle.

## 2. Principles this model realizes

| Overview principle | How the data model realizes it |
|---|---|
| Flat-first storage (P1) | A record is a self-contained value, not a row in a normalized relation. |
| No mandatory foreign keys (P2) | References between records are ordinary typed values. |
| No mandatory JOINs (P3) | Denormalized reads are served by projections, not by joining at read time. |
| No requirement to normalize (P4) | A record can carry optional bounded JSON / metadata inline. |
| No sequential integer PKs (P5) | Records use UUIDv7 (ADR-002), not a global counter. |
| Independent records with global IDs (P6) | Every record has a globally unique, permanent ID. |
| Indexes independent of storage (P11) | Indexes are separate structures maintained at commit time, never embedded in a record. |

## 3. The flat record — logical anatomy

A logical record is a typed, versioned, self-describing value. The components:

| Component | Meaning | Owner |
|---|---|---|
| **Record ID** | Globally unique, permanent identifier (UUIDv7, ADR-002). | Identity layer |
| **Schema version** | Which version of the table schema this record was written under. | Catalog |
| **Record version** | Monotonic per-record version (MVCC lineage; see ADR-005). | Transaction layer |
| **Commit timestamp / version metadata** | `CommitTs` used to order versions and to build snapshots. | Transaction layer |
| **Typed fields** | A sparse set of `column_id -> typed value` pairs. | This document |
| **Optional bounded JSON** | A single bounded JSON value (bytes ceiling), a *field type*, not the record encoding. | This document |
| **Optional metadata** | Small, system/application key–value hints (TTL, region, tags). | This document |
| **Index references** | Which indexes cover this record's table/columns — held in the **catalog**, not in the record. | Index subsystem (ADR-004) |

Two identity concepts must not be conflated:

- The **record ID** is data-layer identity and is permanent.
- The **record version** is a *version of the value* of that record; the same record ID can
  have many versions over time (MVCC). A record version is never an identity.

## 4. Example logical schemas (canonical, from `PLAN.md` §4)

```sql
CREATE TABLE users (
    id UUID PRIMARY KEY,
    name VARCHAR(150),
    email VARCHAR(255),
    metadata JSON
);

CREATE TABLE orders (
    id UUID PRIMARY KEY,
    user_id UUID,
    status VARCHAR(30),
    total DECIMAL(12,2),
    metadata JSON
);

CREATE TABLE order_items (              -- used by projections (§5 of PLAN.md)
    id UUID PRIMARY KEY,
    order_id UUID,
    product_name VARCHAR(150),
    quantity INTEGER,
    price DECIMAL(12,2)
);
```

`CREATE TABLE` here defines a **schema** (a named set of typed columns with stable column
IDs). It does **not** establish referential constraints between tables.

## 5. `user_id` is just a typed value

In `orders`, the `user_id` column is a `UUID`-typed field. It carries **no** implicit
semantics:

- It does **not** create a foreign key.
- It does **not** enforce referential integrity.
- It does **not** require or imply a JOIN.

Consequences, stated as facts:

- ReduntDB **does not** reject an `orders` insert because the referenced `users` row is
  missing. Whether a dangling reference is acceptable is an **application** decision.
- Associating an order with a user is done by the application writing the identifier, or by
  a **physical projection** (ADR-006) that materializes the user's fields into a flattened
  read model (`order_flat`). The projection's `REFERENCES ... VIA ...` clause expresses
  *source-field mapping and materialization* — not a foreign key and not a pointer.
- If an application wants enforced references, it can encode that as a validation rule, a
  unique/partial index, or a projection invariant. It is opt-in, never the default.

## 6. Typed value system

Every field value is one of the following types. Each type has a stable **type tag** used by
the physical encoding (see `record-format.md`) and a defined **order** used by the canonical
`IndexKey` contract (ADR-004).

| Type | Logical meaning | Physical tag (v1) | Notes |
|---|---|---|---|
| `Null` | Absent / explicit null | `0x00` | Distinct from "column not present in this record version." |
| `Bool` | true / false | `0x01` | |
| `Int` | Signed 64-bit integer | `0x02` | Zigzag + varint on disk. |
| `Float` | IEEE-754 binary64 | `0x03` | Approximate; not for money. |
| `Decimal` | Fixed-point `(precision, scale)` | `0x04` | Exact; use for money (`DECIMAL(12,2)`). |
| `String` | Variable-length UTF-8 | `0x05` | Bounded by column length (`VARCHAR(n)`). |
| `Bytes` | Opaque byte string | `0x06` | |
| `UUID` / `Id` | 128-bit identifier | `0x07` | UUIDv7 (ADR-002). |
| `Timestamp` | Microsecond instant (UTC) | `0x08` | Signed `i64` micros since Unix epoch. |
| `JSON` (bounded `JSON(n)`) | Bounded JSON document | `0x09` | Byte ceiling `n`; bounded arrays. |

### 6.1 Ordering and equality semantics

Ordering is defined **per declared column type**, because a column's type is fixed by its
schema. Cross-type ordering is deliberately **undefined**: values of different types are not
comparable, and the planner must insert an explicit cast if a mixed comparison is required.
This keeps the canonical `IndexKey` encoding (ADR-004) total and deterministic.

- **Total order:** every type defines a total order so that ordered indexes (B-tree) are
  well-defined. `Bool`: `false < true`. `Int`/`Float`/`Decimal`: numeric order. `Timestamp`:
  chronological. `UUID`/`Bytes`: unsigned lexicographic byte order. `String`: UTF-8 byte
  order (Phase 0 defines **binary collation only**; locale/collation is a roadmap item).
- **`Null` ordering:** `Null` receives the lowest sort tag, so it sorts **before** every
  non-null value in ascending order. This makes indexes total-order-safe.
- **`Null` equality (query semantics):** predicate evaluation follows SQL **three-valued
  logic** — `NULL = x` and `NULL = NULL` yield `UNKNOWN`, not `TRUE`. This is a *query*
  rule and is distinct from the storage order above. Implementations must not silently map
  `NULL = x` to `FALSE`.
- **UUIDv7 sort locality:** because UUIDv7 is time-sortable, bytewise UUID order is
  approximately insertion-time order, giving good index locality (ADR-002).
- **JSON ordering:** a general bounded JSON value has **no** defined order. It can be
  indexed only by extracting a typed path (a JSON path index, roadmap) — never by ordering
  the opaque document.

## 7. Decision DM-1 — Flat record model

- **Problem:** How should the top-level unit of data be structured so that storage and
  queries follow application access patterns rather than relational normalization?
- **Candidate approaches:** (a) relational rows with mandatory keys/FKs; (b) nested document
  (a "table is a document tree"); (c) flat, self-contained typed record + independent
  indexes + projections.
- **Advantages (c):** records are independent values, so writes touch one record and its
  indexes; no global key allocator; denormalized reads are served by projections; JSON and
  metadata can absorb semi-structured data without normalization.
- **Disadvantages (c):** denormalization can duplicate data; referential integrity becomes
  the application's responsibility; without projections, some reads require application-side
  assembly.
- **Performance implications:** write path is a single-record commit plus index updates —
  predictable and cache-friendly. Read path cost depends on projections/indexes; JOIN-free.
- **Operational implications:** schema is per table; there is no FK graph to validate on
  write; correctness of cross-record references is an application/projection concern.
- **Recommended approach:** (c).
- **Confidence:** high.
- **Status:** **Final (Phase 1)** — this is a defining decision (overview §2).

## 8. Schema versioning and evolution

Each table has a monotonic `schema_version` (u32). Records carry the `schema_version` they
were written under, so a reader decodes each record with the correct schema; the catalog
retains a **version history**.

Rules:

1. **Column IDs are stable and never reused.** A `column_id` is assigned once and is the
   permanent key for that column across all schema versions. This is what makes additive
   evolution cheap.
2. **Additive changes only bump the version.** Adding a column (or an optional field) is
   additive: it increments `schema_version`. **Existing records are not rewritten**; a reader
   treats the new column as *absent* for older record versions (logically `Null`).
3. **Drop = tombstone.** Dropping a column marks it deleted in the catalog (a tombstone) but
   **retains its `column_id` forever**. Readers ignore it. Physical bytes may be reclaimed
   lazily by compaction (see `storage-engine.md`), never by an eager in-place rewrite.
4. **Type changes are not in-place.** Changing a column's type is a breaking change: define a
   *new* column (new `column_id`) and migrate via a projection or a backfill; do not silently
   reinterpret stored bytes.
5. **Projection interaction.** Projections (ADR-006) declare their own schema and column
   lineage. A source schema change is a **change event** that may require projection schema
   evolution; the dependency registry must know about it (PLAN.md §5.2).

### 8.1 Decision DM-2 — Versioned, tombstoning schema evolution

- **Problem:** How to evolve schemas without rewriting every record or breaking readers.
- **Candidates:** (a) rewrite all records on every DDL; (b) per-record schema tag + stable
  column IDs + tombstones (chosen); (c) a single always-current schema with in-place rewrite.
- **Advantages (b):** DDL is cheap (metadata-only for additive changes); readers decode
  by per-record version; dropped columns cost only catalog space until compaction.
- **Disadvantages (b):** readers must handle multiple schema versions; the catalog must keep
  history; abandoned columns can accumulate unreclaimed bytes if compaction never runs.
- **Performance implications:** additive DDL is O(1) catalog work, not O(records). Read cost
  gains a version lookup; cache the resolved schema per version.
- **Operational implications:** schema history must be backed up with data; tombstones must
  not be garbage-collected until no live version references them.
- **Recommended approach:** (b).
- **Confidence:** high for additive/add-column semantics; medium for full online type
  migrations (deferred).
- **Status:** **Provisional** (Phase 1) — additive rules are stable; migration tooling is
  not yet designed.

## 9. Logical schema vs. physical encoding

These are **separate layers** (overview §3.1, `PLAN.md` §9.1):

- The **logical schema** is the typed, versioned contract above: named columns, stable
  `column_id`s, types, bounds, projections, lineage. It lives in the **catalog**.
- The **physical encoding** is the compact binary record form (ADR-003,
  `record-format.md`): a header plus a *sorted array* of `(column_id, type_tag, length,
  payload)` tuples, varint/zigzag integers, and a trailing CRC32.

Facts that follow from the separation:

- JSON is **never** the mandatory physical representation of a record (overview §4,
  `PLAN.md` §14). JSON is *one bounded field type* (`JSON(n)`).
- The storage engine does not need to know whether a physical record belongs to a table or a
  projection: **both use the same storage primitives** (`PLAN.md` §9.1).
- Changing the physical encoding (e.g., a new format version) is independent of changing the
  logical schema, and vice versa. They are versioned separately.

## 10. Identity vs. partition key vs. physical location

**Identity ≠ routing ≠ location** (overview §3.5, `PLAN.md` §8.1). These are distinct
concepts and must never be collapsed into one identifier:

```
                         (identity: global, permanent, immutable)
   Record.id  UUIDv7 ────────────────────────────► never changes; never reused
        │
        │  the record also carries a typed
        │  partition_key value (e.g. tenant_id / user_id / composite)
        ▼
   ┌──────────────────┐
   │  partition_key   │  logical routing input (a *value*, chosen by the schema/app)
   └──────────────────┘
        │
        │  stable / bounded hash  (NOT hash(key) % node_count)
        ▼
   ┌────────────────────────┐
   │  virtual partition #N  │  fixed count (candidate 4096), independent of node count
   └────────────────────────┘
        │
        │  partition map   (control plane)
        ▼
   ┌──────────────────┐
   │  node / shard    │  e.g. Node B, shard 3, ownership epoch 7
   └──────────────────┘
        │
        ▼
   ┌──────────────────┐
   │ physical location│  disk file / SSTable / redb page / replica
   └──────────────────┘
```

Consequences:

- Moving a record between nodes (rebalancing, migration) **never changes its ID**. Only the
  partition-map/epoch layer changes (ADR-007).
- Routing is computed from the **partition key**, not from the ID, so related records can be
  **colocated** by sharing a logical partition key (`orders`, `order_items`, `order_flat`).
- The partition count is fixed and node-count-independent, so adding/removing a node
  reassigns whole virtual partitions and moves the minimum necessary data.

## 11. Index references are independent of the record

A record **does not contain its index representation** (overview §3.4, `PLAN.md` §7.1).
Instead:

- The **catalog** owns the mapping *table/column → index(es)*.
- Index entries are separate storage structures, updated at commit time, keyed by the
  canonical order-preserving `IndexKey` (ADR-004).
- Because the record carries `(table_id, record_id, record_version)` and the schema carries
  column IDs, the index subsystem can locate and update entries without the record embedding
  pointers.

## 12. Facts, assumptions, and recommendations

- **Facts:** UUIDv7 is the Phase-1 ID (ADR-002). Record encoding is compact binary; JSON is a
  bounded field (ADR-003, overview §3.1). Indexes are independent (ADR-004). Identity,
  routing, and location are separate (ADR-007).
- **Assumptions:** applications accept application-managed referential integrity by default;
  binary collation suffices for Phase-1 string ordering; bounded JSON ceilings are sufficient
  for semi-structured payloads. Each assumption is falsifiable by a Phase-0 experiment.
- **Recommendations:** keep column IDs immutable; make DDL additive/tombstoning; never let
  the physical substrate's data structure leak into the logical model.

## 13. Open questions

| # | Question | Confidence | Where tracked |
|---|---|---|---|
| 1 | Exact JSON field byte ceiling defaults per column. | Low | DM-2, `record-format.md` |
| 2 | Whether a dense null bitmap is worth it vs. explicit `Null` tag. | Medium | `record-format.md` |
| 3 | Full online type-migration tooling (new column + backfill). | Low | Projection engine (ADR-006) |
| 4 | Null ordering default (`NULLS FIRST` vs `NULLS LAST`) per index. | Medium | ADR-004 |
| 5 | Whether metadata is a distinct region or just reserved columns. | Low | DM-1 |

## References

- ReduntDB canonical overview — `docs/plans/architecture/reduntdb-overview.md` (overview §1–§3).
- `PLAN.md` §4 (data model), §9.1 (logical vs physical records), §13 (architecture questions).
- ADR-002 Record identifiers (UUIDv7) — `docs/plans/decisions/ADR-002-record-identifiers.md`.
- ADR-003 Record format — `docs/plans/decisions/ADR-003-record-format.md`.
- ADR-004 Indexing — `docs/plans/decisions/ADR-004-indexing.md`.
- ADR-006 Projection engine — `docs/plans/decisions/ADR-006-projection-engine.md`.
- ADR-007 Partitioning — `docs/plans/decisions/ADR-007-partitioning.md`.
- RFC 9562 — *Universally Unique IDentifiers (UUIDs)* (UUIDv7). https://www.rfc-editor.org/rfc/rfc9562
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
