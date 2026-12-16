# ReduntDB — Record Format (Physical Encoding)

> Status: Phase 0 — documentation. Implements **ADR-003** (record format) and must stay
> consistent with `docs/plans/architecture/reduntdb-overview.md` §3.1, `PLAN.md` §9.1, and
> `data-model.md`. ADR-003 is **Provisional**: the layout below is **format version 1**, a
> concrete starting point for the Phase-0 experiment, not a frozen standard. This document
> defines bytes only; the logical meaning of fields is in `data-model.md`.

## 1. Scope and non-goals

- **In scope:** the compact binary encoding of a single logical record, its header, its
  field array, integer encoding, null handling, large-value overflow, checksums, and
  forward/backward compatibility.
- **Non-goals:** the key layout inside the KV substrate (`storage-engine.md`), index entry
  encoding (ADR-004), and transaction framing/WAL records (ADR-005).

## 2. Design goals

1. **Small and dense** — records should fit comfortably in a storage page to preserve index
   locality and reduce read amplification.
2. **Self-describing enough to skip** — a reader can locate the next field without the full
   schema (helps forward compatibility and partial decode).
3. **No mandatory JSON** — JSON is one bounded field type, never the record container
   (overview §4; `PLAN.md` §14).
4. **Cheap to verify** — a trailing checksum detects corruption and torn reads.
5. **Extensible** — the format can gain tags/flags without breaking older readers that can
   skip what they do not understand.

## 3. Decision RF-1 — compact binary, not JSON (ADR-003)

- **Problem:** What is the mandatory on-disk representation of a record?
- **Candidate approaches:** (a) JSON text; (b) BSON-like tagged documents; (c) a compact
  typed binary layout with a header + sorted typed-field array; (d) a columnar/column-store
  layout per record.
- **Advantages of (c):** no per-value key strings (column IDs replace names); integers are
  varint/zigzag; types are single-byte tags; fields are sorted for predictable decode and
  skip; the same primitives serve tables and projections.
- **Disadvantages of (c):** schema-dependent decoding; harder to inspect by eye than JSON;
  needs careful versioning; variable-length fields need a length/offset scheme.
- **Performance implications:** (c) is materially smaller and faster to decode than JSON for
  typed data; no string key hashing; better cache density. JSON would inflate size and cost
  parse time on every read.
- **Operational implications:** (c) requires a catalog for schema resolution and a format
  version discipline. JSON remains available as a *bounded field* for genuinely schemaless
  payloads.
- **Recommended approach:** (c). JSON is a bounded field type (`JSON(n)`), never mandatory.
- **Confidence:** high on rejecting JSON-as-encoding; medium on the exact byte layout.
- **Status:** **Provisional** (matches ADR-003).

### 3.1 Why JSON is not the physical encoding

Storing every record as JSON forces: per-field key strings, text number encoding, no static
typing, and a full JSON parse on the read path. Bounded JSON is still supported — as the
`JSON(n)` field type with a byte ceiling and bounded arrays — because semi-structured data is
a real workload (e.g. `metadata JSON`). The two ideas coexist: typed columns for the hot,
queryable fields; one bounded JSON column for the rest.

## 4. Version 1 wire layout

### 4.1 Header

| Field | Type | Encoding | Purpose |
|---|---|---|---|
| `format_version` | `u8` | fixed 1 byte | Physical format discriminator (this document = `1`). |
| `record_id` | 16 bytes | fixed, UUIDv7 | Global, permanent identity (ADR-002). Fixed-width and placed at a known offset so it is extractable without parsing varints. |
| `table_id` | `u64` | varint | Logical table/projection this record belongs to. |
| `schema_version` | `u32` | varint | Schema version the record was written under (`data-model.md` §8). |
| `record_version` | `u64` | varint | MVCC lineage counter for this record. |
| `commit_timestamp` | `u64` | varint | `CommitTs` (HLC micros); orders versions and defines snapshots (ADR-005). |
| `flags` | `u32` | varint, bitfield | Reserved bits: `0x01` = has-overflow, `0x02` = record is a tombstone, `0x04` = has-metadata; higher bits reserved. |

Notes:

- `record_id` is **fixed 16 bytes** immediately after `format_version`; everything else is
  varint so the header stays small for the common case.
- The **typed `id` column is not duplicated** in the field array — the header `record_id` *is*
  that field. The catalog knows `id` maps to `record_id` (see `data-model.md` §3).

### 4.2 Field array

Immediately after the header:

```
field_count : varint(u32)
repeat field_count times, in ascending column_id order:
    column_id : varint(u32)          -- stable, never reused (data-model.md §8)
    type_tag  : u8                   -- from the type table below
    length    : varint(u32)          -- present iff the type is variable-length
    payload   : length bytes
```

| Type tag | Type | Payload encoding | `length` present? |
|---|---|---|---|
| `0x00` | Null | (empty) | yes (`0`) |
| `0x01` | Bool | 1 byte | no |
| `0x02` | Int | zigzag varint(`i64`) | no (self-delimiting) |
| `0x03` | Float | 8 bytes IEEE-754 LE | no |
| `0x04` | Decimal | varint `scale` + zigzag varint `unscaled i128` | no |
| `0x05` | String | UTF-8 bytes | yes |
| `0x06` | Bytes | raw bytes | yes |
| `0x07` | UUID | 16 bytes | no |
| `0x08` | Timestamp | zigzag varint(`i64` micros) | no |
| `0x09` | JSON(n) | encoded JSON bytes (ceiling `n`) | yes |

### 4.3 Trailer

```
crc32 : u32 LE    -- CRC32 over every byte from offset 0 up to (not including) the CRC
```

## 5. Integer encoding: varint and zigzag

- **Unsigned varint (LEB128):** 7 bits per byte, little-endian groups, continuation bit `0x80`
  set on all but the last byte. Used for `table_id`, `schema_version`, `record_version`,
  `field_count`, `column_id`, lengths, and `commit_timestamp`.
- **Zigzag + varint:** signed integers are zigzag-mapped (`0, -1, 1, -2, 2, ... -> 0, 1, 2, 3, 4`)
  then varint-encoded, so small-magnitude negatives stay small. Used for `Int`, `Timestamp`,
  and `Decimal`'s unscaled value.
- **Why:** most values (small IDs, short lengths, recent-but-not-huge versions) fit in 1–3
  bytes; a fixed `u64` would waste 5–7 bytes each.

## 6. Null representation

Two viable schemes; both must be evaluated in the Phase-0 record-storage experiment:

| Scheme | How | Pro | Con |
|---|---|---|---|
| **Explicit `Null` tag** (default) | Absent column → omit the field entirely; explicitly-null column → a `0x00` entry | Sparse records cost nothing for absent fields; no schema needed to size a bitmap | An explicitly-null field still costs ~3 bytes |
| **Null bitmap** | `ceil(max_column_id/8)`-byte bitmap in the header; field array stores only non-null values | One bit per column regardless of count | Wasteful for sparse `column_id`s; requires schema to know the column count |

**Recommendation:** explicit `Null` tag as the v1 default (sparse-friendly, schema-independent).
A dense null bitmap is a **future optimization** for tables with many columns and many nulls.
Note: "column absent" (older `schema_version`) and "column explicitly `Null`" are distinct on
the wire; both read as logical `Null` (`data-model.md` §6.1).

## 7. Variable-length fields: length-prefix vs. offset table

- **Length-prefix (chosen for v1):** each variable field stores its own `length`. Decoding is
  a single forward pass; a field can be skipped without the schema; unknown tags are
  skippable.
- **Offset table (alternative):** an array of `u16`/`u32` offsets after the header allows
  **O(1) random access** to the *N*th variable field, at the cost of a fixed overhead and a
  second pass to build. Worth it only when a workload repeatedly random-accesses a single
  large variable field by position.

**Recommendation:** length-prefix for v1; revisit offsets if profiling shows random field
access dominates.

## 8. Large-value overflow (out-of-line values)

Records must stay small for page fit and index locality. When a variable-length field
(`String`, `Bytes`, `JSON`) exceeds a **threshold** (candidate default **4 KiB**, to be
finalized by experiment):

1. The payload is written **out-of-line** into an overflow region keyed by
   `(table_id, record_id, record_version, column_id, fragment_index)`.
2. The in-record field entry keeps its `type_tag` but sets the header `flags` **has-overflow**
   bit, and its payload becomes a compact **overflow reference**: `length` (total logical
   bytes) + `varint` fragment count + the fragment keys (or the containing KV keys).
3. Very large values are **chunked** so a single overflow entry does not itself become
   unbounded.

Consequences:

- The common small-record path never pays for overflow machinery.
- Overflow values are read only when the column is actually accessed (lazy materialization).
- Deletion/reclamation must handle orphaned overflow fragments on version supersession —
  a task for compaction (`storage-engine.md` §6).

**Confidence:** medium — the threshold and chunk size are workload-dependent and must be
tuned by the Phase-0 record-storage / storage experiments.

## 9. Worked example — encode and decode

### 9.1 Input (logical record, `users`)

```
id       = 0191b2c3-d4e5-7f00-8000-000000000001   (UUIDv7)
name     = "Ada"
email    = "ada@example.com"
metadata = {"region":"APAC"}                      (JSON, 17 bytes)
```
Column IDs: `id=1`, `name=2`, `email=3`, `metadata=4`. `table_id=1`, `schema_version=1`,
`record_version=1`, `commit_timestamp=1767000000000000` (µs), `flags=0`.

### 9.2 Encoded bytes (format version 1)

```
offset  bytes                                              field
0x00    01                                                 format_version = 1
0x01    01 91 B2 C3 D4 E5 7F 00 80 00 00 00 00 00 00 01    record_id (16 bytes)
0x11    01                                                 table_id = 1
0x12    01                                                 schema_version = 1
0x13    01                                                 record_version = 1
0x14    80 E0 C5 FA BB E2 91 03                            commit_timestamp = 1767000000000000
0x1C    00                                                 flags = 0
0x1D    03                                                 field_count = 3
0x1E    02 05 03 41 64 61                                  col 2 String len 3 "Ada"
0x24    03 05 0F 61 64 61 40 65 78 61 6D 70 6C 65 2E 63 6F 6D   col 3 String len 15 email
0x36    04 09 11 7B 22 72 65 67 69 6F 6E 22 3A 22 41 50 41 43 22 7D   col 4 JSON len 17 metadata
0x4A    CRC0 CRC1 CRC2 CRC3                                crc32 (LE) over 0x00..0x49
```

Total: **78 bytes** (`0x4E`).

Note the typed `id` column (`column_id=1`) does **not** appear in the field array — the
header `record_id` carries it (see §4.1).

### 9.3 Decode trace

1. Read `format_version = 0x01`; select the v1 decoder.
2. Copy `record_id` = `0191b2c3-d4e5-7f00-8000-000000000001` from `0x01..0x10`.
3. Varint-decode `table_id = 1`, `schema_version = 1`, `record_version = 1`.
4. Varint-decode `commit_timestamp`: bytes `80 E0 C5 FA BB E2 91 03` → 7-bit groups
   `0, 0x60, 0x45, 0x7A, 0x3B, 0x62, 0x11, 0x03` →
   `1767000000000000`. Confirm it is the **last** varint byte (high bit clear) at `0x1B`.
5. `flags = 0` (no overflow, not a tombstone).
6. `field_count = 3`.
7. Field 1: `column_id=2`, `type_tag=0x05 (String)`, `length=3`, payload `41 64 61` = `"Ada"`.
8. Field 2: `column_id=3`, `type_tag=0x05`, `length=15`, payload = `"ada@example.com"`.
9. Field 3: `column_id=4`, `type_tag=0x09 (JSON)`, `length=17`,
   payload = `{"region":"APAC"}`.
10. `column_id=1` is absent from the array; resolve it from the header `record_id` per the
    schema (`id -> record_id`).
11. Compute CRC32 over `0x00..0x49` and compare with the 4 trailing bytes. On mismatch,
    reject the record (corruption / torn write).

Decoded logical record:

```
users{ id=0191b2c3-…-0001, name="Ada", email="ada@example.com", metadata={"region":"APAC"} }
```

## 10. Extension / versioning strategy

- **`format_version` selects the decoder.** A reader supports a contiguous range of versions.
  A record with a *higher* version than the reader supports is rejected (forward-compat is
  not assumed) unless an explicit compatibility rule exists.
- **New type tags are appended**; an older reader that encounters an unknown tag **must** be
  able to skip it — which requires the field to be skippable. With length-prefix encoding
  (§7) every variable field is skippable; fixed-width tags are known by tag, so an unknown
  *fixed* tag is an error. This is why length-prefix is preferred for forward compatibility.
- **Reserved `flags` bits** allow adding record-wide features (e.g. compression marker,
  column-group presence) without a version bump.
- **Header extension:** a new version may append header fields after `flags`; older decoders
  distinguish by `format_version`.
- **Schema version is orthogonal:** `schema_version` evolves per `data-model.md` §8; it does
  not change the byte format.

## 11. Facts, assumptions, and recommendations

- **Facts (ADR-003):** encoding is compact binary; JSON is a bounded field type; a trailing
  checksum exists. Integer fields use varint/zigzag.
- **Assumptions:** 4 KiB is a reasonable overflow threshold; binary collation is enough for
  Phase 1; UUIDv7's 16-byte fixed width at a known offset is worth its cost.
- **Recommendations:** ship format v1 with length-prefix fields and explicit `Null` tags;
  keep the layout provisional pending the record-storage experiment; treat the threshold and
  chunking as tunables, not constants.

## 12. Open questions

| # | Question | Confidence | Tracked by |
|---|---|---|---|
| 1 | Exact overflow threshold and chunk size. | Low | Experiment 1 (`docs/plans/experiments/record-storage.md`) |
| 2 | Explicit `Null` tag vs. dense null bitmap. | Medium | Experiment 1 |
| 3 | Compress individual fields (e.g. LZ4/Zstd)? | Low | Experiment 1 / ADR-003 |
| 4 | CRC32 vs. CRC32C vs. xxHash for the trailer. | Medium | Experiment 1 |
| 5 | Should `commit_timestamp` be varint or fixed `u64` (predictable width)? | Medium | ADR-005 |
| 6 | Decimal physical form (`scale` + `i128` vs. string). | Medium | `data-model.md` §6 |

## References

- ADR-003 Record format — `docs/plans/decisions/ADR-003-record-format.md`.
- ADR-002 Record identifiers (UUIDv7) — `docs/plans/decisions/ADR-002-record-identifiers.md`.
- ReduntDB canonical overview §3.1 — `docs/plans/architecture/reduntdb-overview.md`.
- `data-model.md` — logical types, column IDs, schema versioning (this directory).
- `storage-engine.md` — KV substrate and version chains (this directory).
- `PLAN.md` §9.1 (logical vs. physical records), §11 Exp.1 (record storage).
- RFC 9562 — *UUIDs* (UUIDv7). https://www.rfc-editor.org/rfc/rfc9562
- Protocol Buffers — *Encoding* (varint / zigzag reference). https://protobuf.dev/programming-guides/encoding/
- Koopman, P., Chakravarty, T. *Cyclic Redundancy Code (CRC) Polynomial Selection for
  Embedded Networks.* DSN 2004. https://users.ece.cmu.edu/~koopman/pubs/koopman04_crc_poly_embedded.pdf
