# ADR-003: Record Format (Physical Encoding)

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-003 |
| Title | Physical record format — compact binary, JSON as a bounded field type |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-001 (storage engine), ADR-002 (identifiers), ADR-004 (indexing), ADR-005 (transactions) |
| Supersedes | — |

## Context / Problem

ReduntDB must define the **mandatory on-disk byte representation of a record**
(`PLAN.md` §9.1). It must be small and dense, self-describing enough to skip unknown fields,
**never** JSON-by-default, cheap to verify, and extensible without breaking older readers
(`record-format.md` §2). The representation sits **above** the KV substrate (ADR-001) and is
independent of both the substrate and the logical schema; JSON is one *bounded field type*
(`JSON(n)`), never the record container (overview §4; `PLAN.md` §14).

```
 wire layout (format version 1)
 ┌──────────┬─────────────┬─────────┬──────────────┬─────────┬──────────┬──────────┐
 │ fver u8  │ record_id   │ table_id│ schema_ver   │ rec_ver │ commit_ts│ flags    │
 │  (1 B)   │  (16 B)     │ varint  │ varint       │ varint  │ varint   │ varint   │
 ├──────────┴─────────────┴─────────┴──────────────┴─────────┴──────────┴──────────┤
 │ field_count: varint(u32)                                                         │
 │ repeat field_count times, ASCENDING column_id:                                   │
 │     column_id varint │ type_tag u8 │ [length varint iff variable-length] │ payload│
 ├──────────────────────────────────────────────────────────────────────────────────┤
 │ crc32: u32 LE  (over every byte from offset 0 up to, not incl., the CRC)          │
 └──────────────────────────────────────────────────────────────────────────────────┘
```

## Decision

Adopt a **compact binary record encoding**: a header, a **sorted typed field array**, and a
trailing checksum.

1. **Header:** `format_version` (u8), `record_id` (fixed 16 B UUIDv7), then varint
   `table_id`, `schema_version`, `record_version`, `commit_timestamp`, and a varint `flags`
   bitfield (`has-overflow`, `tombstone`, `has-metadata`; higher bits reserved).
2. **Field array:** `field_count` then, in **ascending `column_id` order**, each field as
   `column_id | type_tag | [length] | payload`. Types: `Null, Bool, Int, Float, Decimal,
   String, Bytes, UUID, Timestamp, JSON(n)`.
3. **Integer encoding:** unsigned **varint (LEB128)** for IDs/versions/lengths; **zigzag +
   varint** for signed `Int`, `Timestamp`, and `Decimal`'s unscaled value.
4. **Checksum:** a trailing **CRC32** over the whole record detects corruption/torn reads.
5. **Variable fields use a length prefix** (single forward pass; unknown tags skippable).
6. **JSON is a bounded field type** (`JSON(n)` with a byte ceiling and bounded arrays) — never
   the mandatory encoding.
7. **Large values overflow out-of-line** (see below) so records stay page-friendly.
8. **Versioning:** `format_version` selects the decoder; **new type tags are appended** and must
   be skippable; `schema_version` (logical, `data-model.md` §8) evolves **orthogonally** to the
   byte format.

### Out-of-line overflow (large values)

When a variable-length field (`String`/`Bytes`/`JSON`) exceeds a **threshold** (candidate
default **4 KiB**, to be validated), the payload is written out-of-line into an overflow region
keyed by `(table_id, record_id, record_version, column_id, fragment_index)`; the in-record entry
keeps its `type_tag`, sets the `has-overflow` flag, and stores a compact overflow **reference**
(total length + fragment count + fragment keys). Very large values are **chunked**; the common
small-record path never pays for overflow machinery, and overflow bytes are read lazily.

## Candidate Approaches Considered

| Candidate | Description |
|-----------|-------------|
| (a) JSON text | Every record stored as a JSON document. |
| (b) BSON-like tagged document | Length-prefixed, typed elements with field names inline. |
| (c) Compact typed binary (header + sorted typed field array) | **Recommended.** |
| (d) Per-record columnar layout | Column-store per record. |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| (a) JSON text | Human-readable; schema-flexible | Per-field key strings; text numbers; no static typing; **full JSON parse on every read**; larger on disk; collides with `PLAN.md` §14 (no mandatory JSON) |
| (b) BSON-like | Typed; length-prefixed; proven (MongoDB) | Field names repeated **inside every document** ⇒ space cost; not columnar (`docs/inspirations/mongodb.md` §2); still JSON-shaped overhead |
| **(c) compact binary** | No per-value key strings (column IDs replace names); varint/zigzag integers; 1-byte type tags; **sorted for predictable decode & skip**; same primitives serve tables and projections | Schema-dependent decode (needs the catalog); not human-readable; careful versioning; variable fields need a length/offset scheme |
| (d) per-record columnar | Fast same-column access across records | Poor fit for single-record OLTP; complex; no Phase 0 workload justifies it |

## Performance Implications

- (c) is materially **smaller and faster to decode** than JSON for typed data: no string-key
  hashing, denser cache footprint, and integers that cost 1–3 bytes instead of textual digits.
- **Varint/zigzag** keeps small IDs, versions, and lengths compact (a fixed `u64` would waste
  5–7 bytes each).
- **Sorted fields + length-prefix** enable a single forward decode pass and cheap field skipping;
  a **projection-pruning** reader can decode only referenced column IDs (ADR-004 §10).
- **Out-of-line overflow** keeps the hot path small and preserves index/page locality; overflow
  reads are paid only when the column is accessed.
- A trailing CRC adds a single linear pass; the exact checksum choice is a tunable (open
  question). All of these are **structural expectations**; the record-storage experiment
  (Experiment 1) must measure encode/decode cost, size, and memory.

## Operational Implications

- Decoding requires the **catalog** to resolve `(table_id, schema_version) → schema`; the catalog
  must therefore be durable and consistent with data (ADR-001 `0x04` keyspace).
- **Format-version discipline:** a reader supports a contiguous range of `format_version`s; a
  record with a *higher* version than the reader supports is rejected (forward-compat is not
  assumed unless an explicit rule exists).
- **Skippability is an operational requirement for forward compatibility:** with length-prefix
  encoding every variable field is skippable; an unknown *fixed-width* tag is an error — this is
  why length-prefix is preferred over an offset table for v1.
- Overflow fragments must be **reclaimed** when a record version is superseded (compaction/GC,
  `storage-engine.md` §6); orphaned fragments are an operational hazard.
- Backup/restore and schema history must travel together, since bytes alone are not meaningful
  without the catalog.

## Recommendation and Rationale

Adopt **(c)**: compact binary, header + sorted typed field array, varint/zigzag, trailing CRC32,
length-prefixed variable fields, explicit `Null` tag (sparse-friendly, schema-independent), and
out-of-line overflow above a threshold. JSON remains available **only** as the bounded `JSON(n)`
field type for genuinely semi-structured payloads (`metadata JSON`). Rationale: this is the
smallest/fastest representation for typed data, reuses the same primitives for tables and
projections, avoids JSON's per-read parse and per-key strings, and gives a clean, skippable
extension path. The exact byte layout is deliberately a **starting point** (format v1), with the
overflow threshold, null-bitmap strategy, checksum algorithm, and field compression left as
measured tunables.

## Confidence Level

**High on rejecting JSON as the encoding** and adopting compact binary — this is fixed by
overview §4 / `PLAN.md` §14 and is well-grounded (BSON/column-store evidence). **Medium on the
exact byte layout:** the overflow threshold, explicit-`Null` vs null-bitmap choice, CRC32 vs
CRC32C vs xxHash, varint vs fixed `commit_timestamp`, and Decimal physical form are all open
questions (see below) to be resolved by Experiment 1.

## Evidence and References

- `record-format.md` §3–§10 — the format v1 layout, worked encode/decode example, and open
  questions (this ADR implements RF-1 there).
- `docs/inspirations/mongodb.md` §2 — BSON stores field names inside every document and is not
  columnar; motivates column-ID-based encoding.
- `data-model.md` §9 — logical schema vs physical encoding are separate layers; `data-model.md`
  §8 — schema versioning is orthogonal to the byte format.
- Varint/zigzag semantics and CRC polynomial selection (references below).

## Finality and Revisit Triggers

**Provisional.** Revisit if any of:

- Experiment 1 shows the overflow threshold (candidate 4 KiB) or chunk size is wrong for the
  target workloads, or overflow write amplification is too high.
- The explicit-`Null`-tag decision loses to a dense null bitmap for wide, sparse tables.
- The CRC32 choice is shown insufficient (bit-error detection) or too slow vs CRC32C/xxHash.
- The `commit_timestamp` varint-vs-fixed-width question is resolved by ADR-005 (WAL/version
  layout).
- Forward-compatibility requirements change (e.g., a need to read newer formats by older
  readers), forcing a versioned-header redesign.
- Any layout change is a **format change** and must be gated on the record-storage experiment.

## Consequences

**Positive:** dense, page-friendly records; fast typed decode and field pruning; a single
representation serving tables and projections; a JSON escape hatch without paying JSON cost on
the hot path; a clear, skippable extension/versioning story.

**Negative:** decoding is schema-dependent (catalog coupling); records are not human-readable;
versioning must be handled carefully (a wrong skip rule silently corrupts); overflow adds an
out-of-line reclaim responsibility; the precise layout is not yet frozen, so Phase 1 must treat
format v1 as revisable.

## Research re-validation (2026-12-17)

A competitive re-validation
(`docs/plans/reports/phase0-proposal-challenges.md` Q1, recommendation **REC-1**) challenged the
claim that "a decoder can silently misattribute a field" — the same failure mode SQLite's and
PostgreSQL's storage formats guard against with per-record structure + checksums. The
re-validation established that the format's **structural guarantee is only as strong as its
test coverage**, and that the trailing CRC32 must be proven to *reject* corruption rather than
merely be present.

**Outcome — REC-1 adopted (code-only, implemented).** Property tests in
`crates/redunt-core/src/record.rs` (`mod prop_tests`) now prove, by exhaustive random search,
the three invariants this ADR relies on:

- `record_roundtrips_without_field_drift` — encode → decode is lossless and **no field is
  misattributed** across column ids;
- `any_body_corruption_is_rejected` — flipping any single body byte always yields a decode
  **error** (the CRC genuinely guards, it is not cosmetic);
- `truncation_is_rejected` — a truncated buffer never decodes.

This **strengthens** the "trailing CRC32 detects corruption/torn reads" decision (§Decision 4)
from an assertion into a verified property; no layout changed. The open tunables
(overflow threshold, null-bitmap, CRC32 vs CRC32C/xxHash, varint vs fixed `commit_timestamp`),
and the Experiment-1 measurements, remain open and are unaffected.

### Outcome — REC-6 adopted (measurement-only): JSON text as the reference format

REC-6 asked for one **established** format as a design reference. The Phase 1 benchmark-validation
pass (`ENV-ID env-phase1-2026-12-17-a`; `crates/redunt-bench/benches/record_format.rs`; raw output
`docs/plans/benchmarks/raw/record-format-p1.3-2026-12-17.txt`) adds a **JSON text** reference
(`serde_json`) over the *same* records, with an explicit lossless `Value`→JSON mapping (tagged
`Decimal`/`Bytes`/`Timestamp`; no field silently dropped). Measured (reduced tier, `results.md`
§3.3):

- **Size:** binary **2.2× smaller** on the ADR-003 §9.2 worked example (78 B vs 172 B) and
  **2.35× smaller** on a 1,000-record synthetic mix (90.3 B vs 212.2 B).
- **Encode:** JSON serialize ≈**16×** the binary encode at p50 (1.42 µs vs 0.09 µs).
- **Decode:** JSON parse ≈**3.1×** the binary decode at p50 (0.78 µs vs 0.25 µs), and the JSON
  figure is a **lower bound** (it does not rebuild a `Record`).

These measurements **support retaining the bespoke binary layout** and keeping JSON only as the
bounded `JSON(n)` field type; they corroborate the §Advantages claim (no per-value key strings,
denser integers). **No layout change is made** on a single reduced-tier run, and the
open tunables above remain open. The full per-run numbers, caveats, and reproduction commands are
in `results.md` §3.3 and §12.1.

## References

- RFC 9562 — *UUIDs* (UUIDv7), for the fixed 16-byte `record_id`. https://www.rfc-editor.org/rfc/rfc9562
- Protocol Buffers — *Encoding* (varint / zigzag reference). https://protobuf.dev/programming-guides/encoding/
- Koopman, P., Chakravarty, T. *Cyclic Redundancy Code (CRC) Polynomial Selection for Embedded
  Networks.* DSN 2004.
  https://users.ece.cmu.edu/~koopman/pubs/koopman04_crc_poly_embedded.pdf
- MongoDB `BSON` types and `ObjectId` reference.
  https://www.mongodb.com/docs/manual/reference/bson-types/
- BSON specification. https://bsonspec.org/
- ReduntDB canonical overview §3.1, §4 — `docs/plans/architecture/reduntdb-overview.md`.
- `PLAN.md` §9.1 (logical vs physical records), §11 (Experiment 1), §14 (no mandatory JSON).
