# ReduntDB — Experiment 1: Record Storage

> **Experiment number:** 1 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 1, §12.1; ADR-001, ADR-002, ADR-003;
> `docs/plans/architecture/record-format.md`, `docs/plans/architecture/storage-engine.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (PLAN.md §12.3, §14).

## 1. Objective

Validate that ReduntDB's flat-record storage model — independent records with UUIDv7
identities, typed fields, one bounded JSON column, a compact binary encoding, and per-record
schema/version metadata (ADR-002, ADR-003) — can be encoded, stored, read, updated, deleted,
and batch-inserted through the proposed `StorageEngine` substrate with acceptable throughput,
memory, and disk cost, and that the custom encoding is worth its engineering cost when
compared against at least one existing embedded engine.

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** a compact binary record encoding (format v1, `record-format.md`)
layered over an ordered KV substrate (proposed redb, ADR-001) yields materially smaller
records and lower encode/decode cost than JSON/text encodings, while insert/get/update/delete
throughput and resource use stay within the envelope needed for Phase 1.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | The compact binary format's size/cost advantage over JSON/BSON is unproven | `record-format.md` §3 (RF-1) |
| R2 | The `StorageEngine` trait boundary leaks substrate specifics or adds measurable overhead | `storage-engine.md` §3 |
| R3 | UUIDv7's fixed 16-byte ID and varint/zigzag header inflate records or hurt locality | ADR-002 |
| R4 | The overflow threshold (candidate 4 KiB) and null representation are unvalidated tunables | `record-format.md` §6, §8 |
| R5 | The MVCC version-chain key layout raises write amplification | `storage-engine.md` §5.3 |

## 3. Features to implement (PLAN.md §11 Exp.1)

| # | Feature | Notes |
|---|---------|-------|
| 1 | UUIDv7 IDs | Generation + 16-byte fixed-width storage (ADR-002) |
| 2 | Typed fields | All type tags in `record-format.md` §4.2 |
| 3 | JSON metadata | One bounded `JSON(n)` field, never the record container |
| 4 | Binary serialization | Format v1 header + field array + CRC32 trailer |
| 5 | Schema version | Per-record `schema_version` field |
| 6 | Record version | Per-record `record_version` counter |
| 7 | Insert / Get-by-ID / Update / Delete | Core CRUD over the substrate |
| 8 | Batch insert | Multi-record atomic batch (substrate atomic batch) |

A minimal `StorageEngine` trait (ordered get, prefix/range scan, atomic batch, snapshot read,
durable commit) is part of the prototype, plus one backend: a custom encoding on an existing
embedded engine.

## 4. Test / scenario procedure

1. Define the format-v1 encoder/decoder exactly as `record-format.md` §4 (header, sorted field
   array, CRC32 trailer) and round-trip fuzz it (encode→decode→compare) with `proptest`.
2. Implement the `StorageEngine` trait over the chosen substrate; implement record
   put/get/update/delete on top of the version-chain key layout (`storage-engine.md` §5.3).
3. Generate datasets at the scales in §6 with the documented field mix (typed columns + JSON).
4. Run single-threaded CRUD workloads and measure throughput, latency percentiles, memory, disk.
5. Run batch-insert workloads at several batch sizes; measure records/second and amortized cost.
6. Measure encode/decode cost in isolation (bytes in → bytes out, ns/record).
7. Repeat every workload against the comparator engine (§7) with equivalent durability settings.
8. Record raw results under `docs/plans/benchmarks/`; do not summarize away the configuration.

## 5. What will be measured

- Insert, read (get-by-id), update, delete throughput (records/sec).
- Batch-insert throughput vs. batch size.
- Random-read and read-by-id latency: p50, p95, p99 (`PLAN.md` §12.1).
- Memory consumption (RSS / allocated) during steady state and peak.
- Disk consumption (record store size; index-adjacent bytes where applicable).
- Encode/decode cost (ns/record and bytes/record) for the custom format.
- §12.1 dimensions applicable here: records inserted/read/updated/deleted per second, batch
  write throughput, random read latency, storage size, memory consumption, CPU utilization,
  allocation count where practical, write amplification.

## 6. Datasets and scale targets

Multiple dataset sizes are mandatory; do not extrapolate from the smallest (`PLAN.md` §12.2).

| Dataset | Records | Purpose |
|---------|---------|---------|
| D-S | 10,000 | fast iteration, correctness |
| D-M | 100,000 | stable throughput signal |
| D-L | 1,000,000 | realistic index/locality pressure |
| D-XL | 10,000,000 | where hardware permits |

Field mix per record: UUIDv7 id, 2–3 short strings, 1 integer, 1 decimal, 1 timestamp, and one
`metadata JSON(n)` payload (small, ~100 B; plus a variant exceeding the overflow threshold to
exercise out-of-line storage, `record-format.md` §8).

## 7. Comparison baselines

- **Primary comparator:** at least one existing embedded engine — candidate **redb** (also the
  proposed ADR-001 substrate) and/or **SQLite** for embedded workloads (`PLAN.md` §12.3).
- **Encoding baseline:** the same records stored as JSON text, to isolate the size/cost benefit
  of the binary format.
- **Fairness rules:** equivalent hardware, dataset sizes, data types, indexes, durability
  settings, and query patterns. A durable transactional path is never compared against an
  unsafe non-durable write and declared faster (`PLAN.md` §12.3).
- If a comparison cannot be performed, document why rather than omitting it.

## 8. Method and tooling

- **Benchmark harness:** `criterion` for statistically sound micro- and macro-benchmarks.
- **Correctness:** `proptest` for encode/decode round-trips; unit + integration tests per the
  dev standards (`PLAN.md` §16).
- **Instrumentation:** `tracing` + `metrics` for throughput/latency; OS-level RSS sampling for
  memory; filesystem size measurement for disk.
- **Reporting:** record p50/p95/p99, throughput, dataset size, hardware, OS, Rust version,
  dependency versions, and benchmark configuration (`PLAN.md` §12.1).
- **Environment capture:** document machine, storage device, and durability mode alongside
  results. Nothing here is executed by this document — it describes *how* it will be run.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** the binary encoding is compact; CRUD throughput on the
  proposed substrate is adequate for Phase 1; the trait boundary adds negligible overhead.
- **What would falsify the hypothesis:**
  - Encode/decode cost or record size is not meaningfully better than the JSON baseline.
  - The `StorageEngine` trait costs measurable throughput/latency vs. a direct engine call.
  - Update/delete throughput collapses under the MVCC version-chain layout (R5).
  - Memory or disk growth is unbounded without GC (informs `storage-engine.md` §6).
- A negative result is a valid, valuable outcome (`PLAN.md` §19) and would feed ADR-001 /
  ADR-003 revisions.

## 10. Risks and limitations of the prototype

- Single-node, single-writer prototype; no distribution, no replication (deferred, ADR-007).
- MVCC GC may be simplified or absent in the prototype; write amplification figures may be
  optimistic until GC is included.
- The comparator (redb) has its own durability semantics; layering a ReduntDB WAL over it
  (an Exp.3 question) is not evaluated here.
- Format v1 is provisional; the overflow threshold, null scheme, and CRC choice are unvalidated.
- Results will not be extrapolated to 100M+ records (`PLAN.md` §12.2).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| Insert throughput (D-M) | pending | pending — prototype not yet implemented |
| Read (get-by-id) throughput | pending | pending — prototype not yet implemented |
| Update throughput | pending | pending — prototype not yet implemented |
| Delete throughput | pending | pending — prototype not yet implemented |
| Batch-insert throughput | pending | pending — prototype not yet implemented |
| Insert p99 latency | pending | pending — prototype not yet implemented |
| Record size (binary vs. JSON) | pending | pending — prototype not yet implemented |
| Encode cost (ns/record) | pending | pending — prototype not yet implemented |
| Decode cost (ns/record) | pending | pending — prototype not yet implemented |
| Memory consumption | pending | pending — prototype not yet implemented |
| Disk consumption | pending | pending — prototype not yet implemented |
| Write amplification | pending | pending — prototype not yet implemented |
| Allocation count | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §11 Experiment 1, §12 (benchmarking), §14 (constraints), §16 (dev standards).
- ADR-001 (storage engine), ADR-002 (record identifiers), ADR-003 (record format) — `docs/plans/decisions/`.
- `docs/plans/architecture/record-format.md` — format v1 layout, varint/zigzag, overflow, CRC.
- `docs/plans/architecture/storage-engine.md` — `StorageEngine` trait, key spaces, MVCC key layout.
- `docs/inspirations/storage-engine-comparison.md` — candidate substrates.
- RFC 9562 — *UUIDs* (UUIDv7). https://www.rfc-editor.org/rfc/rfc9562
- Protocol Buffers — *Encoding* (varint / zigzag). https://protobuf.dev/programming-guides/encoding/
- redb — pure-Rust embedded KV store. https://github.com/cberner/redb
- Criterion.rs — statistics-driven benchmarking. https://github.com/bheisler/criterion.rs
