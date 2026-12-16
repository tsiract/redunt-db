# ADR-002: Record Identifiers

## Status

**Final (Phase 1)** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-002 |
| Title | Record identifiers (globally unique, permanent, time-sortable) |
| Status | Final (Phase 1) |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Database Performance Researcher |
| Related | ADR-003 (record format), ADR-004 (indexing), ADR-007 (partitioning) |
| Supersedes | — |

## Context / Problem

ReduntDB's defining model is **flat records with globally unique identifiers** (overview §1.1
P5/P6; `data-model.md` §10). Record identity must satisfy (from `PLAN.md` §4.1):

- Globally unique **without a central allocator**; suitable for **distributed generation**.
- **Efficient index representation** (it is the primary-key index key; ADR-004).
- **Time-sortable where useful** (good index locality).
- Independent of physical partition location; **stable when records migrate** between nodes.
- **Not** a monotonically increasing integer primary key (overview §1.1 P5, `PLAN.md` §4.1).

Identity must never be conflated with routing or location (`data-model.md` §10). The ID is a
data-layer fact; the partition key is a separate typed value hashed to a virtual partition;
the partition map assigns a node. Moving a record must **never** change its ID.

## Decision

Adopt **UUIDv7** (RFC 9562) — a **128-bit**, **time-sortable**, client-generated identifier —
as the record ID for Phase 1.

```
 UUIDv7 (128-bit / 16 B), byte order = lexicographic = time order
 ┌──────────── 48 bits ────────────┬── 4 ──┬─ 12 bits ─┬─ 2 ─┬──────── 62 bits ────────┐
 │ unix_ts_ms (big-endian)         │ ver=7 │ rand_a    │ var │ rand_b                  │
 └─────────────────────────────────┴───────┴───────────┴─────┴─────────────────────────┘
   monotonic, millisecond clock     0123     sub-ms /   10/01   per-record randomness
                                            monotonic  variant (uniqueness + no allocator)
```

Bytewise comparison of UUIDv7 equals chronological comparison, so the byte order *is* the sort
order — the same bytes serve as the primary index key with no extra transform (ADR-004).

## Candidate Approaches Considered

| Candidate | Width | Time-sortable | Allocator | Representation |
|-----------|-------|---------------|-----------|----------------|
| **UUIDv7** | 128 bit (16 B) | Yes (ms) | None | RFC 9562 standard |
| MongoDB `ObjectId` | 96 bit (12 B) | ~Yes (s, random tie-break) | None | 4 B ts + 5 B random + 3 B counter |
| ULID | 128 bit (16 B) | Yes (ms) | None | 48-bit ts + 80-bit randomness, Crockford base32 |
| Snowflake-style | 64 bit (8 B) | Yes (ms) | Yes (worker-id coordination) | ts + worker id + sequence |
| Sequential integer | 32/64 bit | Yes (total) | Yes (central counter) | `BIGINT`/`INT` |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **UUIDv7** | Standard (RFC 9562), 128-bit uniqueness, ms time-sortable, no allocator, fits the fixed 16-byte header slot in ADR-003, sorting = byte order | 16 B vs 8–12 B for alternatives; ms clock skew needs monotonicity handling; index locality only approximate under high concurrency |
| **ObjectId** | Compact (12 B), no allocator, ~time-sortable — proven at massive scale | Only ~second granularity + random tie-break ⇒ weaker index locality; non-standard, MongoDB-specific; 12 B is not a native type in Rust/DB ecosystems |
| **ULID** | 16 B, ms time-sortable, no allocator, human-friendly base32 text form | Text/base32 form is not the natural binary key; less ubiquitous tooling; effectively the same size as UUIDv7 with fewer ecosystem guarantees |
| **Snowflake-style** | Compact 64 B→8 B; strict time ordering; excellent locality | Requires **centralized/time-based coordination** of worker IDs (clock + worker-id allocation); clock-rollback hazards; not location-independent without an allocator; risk of a global bottleneck |
| **Sequential integer** | Smallest keys; perfect locality; simple | Requires a **central allocator** (coordination/hotspot); **forbidden** by overview P5; leaks insertion order; hostile to distributed/partition-independent identity |

## Performance Implications

UUIDv7 is recommended as the default, but `PLAN.md` §4.1 explicitly requires benchmarking it
against an ObjectId-like identifier along these dimensions — **no result is assumed**:

| Benchmark dimension | What to measure | Why it matters |
|---------------------|-----------------|----------------|
| Storage overhead | bytes per ID on disk & in index | 16 B (UUIDv7) vs 12 B (ObjectId) vs 8 B (Snowflake) |
| Index size | total index bytes at N records | ID width × N plus B-tree overhead |
| Insert throughput | inserts/sec under a fixed durability setting | left-most vs random B-tree insertion cost |
| Random vs ordered insertion | insert cost when IDs arrive out of order | UUIDv7 ms ordering vs ObjectId second ordering |
| Cache locality | page/key cache hit rate during scans | time-sortable keys cluster recent writes |
| Distributed partition behavior | spread across virtual partitions | IDs must not force co-location; routing uses the *partition key*, not the ID (`data-model.md` §10) |

Structural expectation (not a measured claim): time-sortable 128-bit keys give **approximate
insertion-order locality**, so the primary index (ADR-004) behaves mostly append-like on the
right edge, while still being globally unique without coordination. UUIDv7's benefit vs a
Snowflake ID is precisely that it needs **no allocator**; its cost is 8 extra bytes vs a
64-bit ID. The benchmark suite must confirm the storage/index-size cost is acceptable.

## Operational Implications

- **No central ID service** to run, scale, or fail — a key operational simplification and a
  prerequisite for horizontal scalability (overview P12).
- IDs are generated **client-side / node-side**, so there is no ID-service hot path or SPOF.
- Clock handling: UUIDv7 embeds a millisecond clock; implementations should enforce
  **monotonicity within a process** to avoid regressions under clock skew (a correctness detail,
  not a uniqueness risk — the random bits cover uniqueness).
- Identity is decoupled from routing/location, so **rebalancing and migration never rewrite
  IDs** (`data-model.md` §10; ADR-007).
- Debuggability: UUIDv7 sorts by creation time, which helps operators correlate events, but the
  ID must not be treated as a security token or as authoritative time.

## Recommendation and Rationale

**Recommend UUIDv7.** It uniquely satisfies every requirement simultaneously: standard (RFC
9562), 128-bit global uniqueness, millisecond time-sortability, **no central allocator**,
location-independence, and a clean fit with the 16-byte fixed header slot of ADR-003 and the
byte-order index key of ADR-004. The alternatives each fail one requirement: ObjectId/ULID trade
standardization or size; Snowflake requires coordination and is not allocator-free; sequential
integers are explicitly forbidden (P5). The 16-byte size is the accepted cost, to be validated
by the §4.1 benchmark dimensions above.

## Confidence Level

**High** for the *choice* (Final, Phase 1): UUIDv7 meets all stated requirements, is a frozen
RFC, and its trade-offs are well understood. Confidence is **Medium** for the *quantitative*
claim that UUIDv7's index locality and storage cost beat an ObjectId-like alternative on
ReduntDB's workload — that must be measured, not assumed (`PLAN.md` §4.1: "Do not assume the
preferred ID is automatically the fastest option").

## Evidence and References

- `PLAN.md` §4.1 — the requirement list and the six benchmark dimensions.
- `data-model.md` §10 — identity ≠ routing ≠ location; `data-model.md` §6.1 — UUIDv7 sort
  locality feeds the ordered `IndexKey`.
- `docs/inspirations/mongodb.md` §2 — ObjectId composition (4 B ts + 5 B random + 3 B counter,
  client-generated, no allocator, ~second-sortable) and ReduntDB's adoption note.
- RFC 9562 defines UUIDv7; it obsoletes the UUIDv1–v5 layout of RFC 4122 for this purpose.

## Finality and Revisit Triggers

**Final (Phase 1).** Revisit only if measured evidence forces it:

- Benchmarks show the 16-byte width causes an unacceptable index-size or storage overhead at the
  target dataset sizes (10k–10M+ records, `PLAN.md` §12.2).
- UUIDv7 insert throughput or locality is materially worse than a compact, allocator-free
  alternative under the versioned write workload.
- A future requirement introduces a legitimate need for shorter IDs end-to-end (e.g., a wire
  protocol with a hard 12/8-byte budget).
- Any change must preserve the invariants "globally unique without a central allocator",
  "stable across migration", and "identity ≠ routing ≠ location".

## Consequences

**Positive:** no ID allocator/SPOF; horizontally scalable ID generation; time-sortable bytes
double as the ordered primary index key (locality, no transform); stable IDs across
rebalancing; a standard, portable 128-bit type.

**Negative:** 16 bytes per ID inflates record headers and every index entry vs an 8/12-byte ID;
millisecond-clock monotonicity must be handled explicitly; sort order is only *approximate*
time order under concurrency, so any code assuming strict global ordering must not rely on it.

## References

- RFC 9562 — *Universally Unique IDentifiers (UUIDs)* (UUIDv7). https://www.rfc-editor.org/rfc/rfc9562
- RFC 4122 — *A Universally Unique IDentifier (UUID) URN Namespace* (superseded by RFC 9562
  for this purpose). https://www.rfc-editor.org/rfc/rfc4122
- MongoDB `ObjectId` reference.
  https://www.mongodb.com/docs/manual/reference/bson-types/#objectid
- ULID specification. https://github.com/ulid/spec
- Twitter Engineering — *Announcing Snowflake* (2010).
  https://blog.x.com/engineering/en_us/a/2010/announcing-snowflake
- `PLAN.md` §4.1 (IDs), §4 and §8.1 (identity vs routing vs location).
