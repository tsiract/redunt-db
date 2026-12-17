# ReduntDB — Storage Engine Architecture

> Status: Phase 0 — documentation. Implements **ADR-001** (storage engine) and connects
> ADR-002 (IDs), ADR-003 (record format), ADR-004 (indexing), and ADR-005 (transactions).
> Must stay consistent with `docs/plans/architecture/reduntdb-overview.md` §3.1 and with
> `docs/inspirations/storage-engine-comparison.md`. **This document is explicitly provisional** —
> see §10.

## 1. Purpose and scope

This document defines how the **logical record model** (`data-model.md`) and its **physical
encoding** (`record-format.md`) map onto a durable **key-value substrate**, and why a
particular substrate is recommended for Phase 1. It does not define index *structures*
(ADR-004), the transaction protocol (ADR-005), or replication (ADR-007).

## 2. The governing principle: logical records are substrate-independent

The logical record model must be **independent of the physical substrate** (overview §3.1).
Concretely:

- The substrate is an **ordered key-value store of opaque byte strings** (keys and values).
- The compact binary record encoding (`record-format.md`) sits **above** the substrate.
- Choosing redb, RocksDB, or a custom LSM must **not** change `data-model.md` or the record
  format. The substrate is a swappable implementation detail behind a trait.

```
        logical layer                 encoding layer            substrate (swappable)
  ┌───────────────────────┐     ┌───────────────────────┐     ┌───────────────────────┐
  │ records, schemas,     │ --> │ compact binary record  │ --> │ ordered KV store       │
  │ versions, indexes,    │     │ (header + field array) │     │ (redb | RocksDB | LSM) │
  │ projections           │     │  ADR-003               │     │  behind StorageEngine  │
  └───────────────────────┘     └───────────────────────┘     └───────────────────────┘
             ▲                                                          │
             └─────────────  no substrate type may leak upward  ────────┘
```

## 3. The `StorageEngine` / `Store` trait abstraction (ADR-001)

- **Problem:** ReduntDB needs durable, ordered, transactional KV storage, but should not be
  welded to one engine's data structures, tuning knobs, or build requirements.
- **Candidate approaches:** (a) hard-code one engine; (b) a trait boundary with one primary
  implementation and alternative backends; (c) a full plugin system with dynamic loading.
- **Advantages of (b):** the logical layers are testable against a simple in-memory or
  temp-file backend; the engine can be swapped (redb → RocksDB → custom LSM) if measurements
  justify it; also acts as a **maintenance-risk boundary** (storage-engine-comparison §5).
- **Disadvantages of (b):** an abstraction boundary has a cost (must not hide capabilities the
  upper layers need, e.g. snapshots, prefix scans, atomic batches, ordered iteration);
  over-generalizing it risks leaking engine features anyway.
- **Performance implications:** a well-designed trait over ordered KV should be zero-cost to
  a monomorphized implementation; avoid `dyn` on the hot path where the concrete type is
  known. Batch/range operations must be first-class to avoid per-key call overhead.
- **Operational implications:** the trait must expose the durability/consistency guarantees
  the layer actually provides (ADR-005 guarantee-documentation rule) so callers never assume
  more than the engine delivers.
- **Recommended approach:** (b) — a minimal trait: ordered get, prefix/range iteration,
  atomic multi-key batch, snapshot read, and a durable commit primitive.
- **Confidence:** high.
- **Status:** **Provisional** (Phase 1) — the trait surface will be refined by Experiment 1.

### 3.1 Minimum trait capabilities (Phase 1)

| Capability | Needed by |
|---|---|
| `get(key)` / `put(key, value)` | record + index access |
| Ordered range / prefix scan | version-chain reads, ordered indexes, overflow |
| Atomic multi-key batch within one commit | record write + index updates + WAL append |
| Snapshot read at a `CommitTs` | MVCC snapshot isolation (ADR-005) |
| Durable commit / flush | durability boundary |
| Statistics (size, range size) | planner, compaction, projections |

## 4. Phase 1 durable substrate — redb (ADR-001)

From `storage-engine-comparison.md` §5 (the canonical recommendation):

- **Decision:** Phase 1 durable single-node substrate = **redb**, behind the trait.
- **Rationale:** pure Rust (no C++ toolchain, easy cross-compilation); real ACID transactions
  and MVCC snapshots (compatible with ADR-005); low operational complexity (no compaction
  daemon, single file, predictable recovery); ordered KV with a clean iterator (sufficient
  for ADR-004).
- **Accepted trade-off:** a copy-on-write B-tree's write path is **less write-optimized than
  an LSM**; ReduntDB's versioned writes are often append-like, which plays to LSM strengths —
  this is exactly why the trait must allow swapping.

### 4.1 Alternatives (evaluated, not chosen for Phase 1)

| Candidate | Why considered | Why not Phase 1 |
|---|---|---|
| **RocksDB** (`rust-rocksdb`) | Best-in-class write throughput (LSM); mature | C++ toolchain + bindgen, tuning surface, compaction ops, higher write amplification — costs Phase 0 wants to avoid while the logical model is unvalidated |
| **Custom LSM** | Full control; potentially highest write throughput | `PLAN.md` §14 forbids writing a custom LSM without first comparing existing engines; very high engineering + correctness cost — **deferred** |
| **Fjall** | Pure-Rust LSM | Viable; kept as an LSM experiment backend, not the Phase 1 default |
| **sled** | Pure Rust | Stability caveat; verify before use |

> Benchmarks for these alternatives are **Phase-0 §12 work** and are **not** fabricated here.
> The comparison document states performance cells as *structural expectations*, not results.

### 4.2 Decision SE-1 — substrate selection

- **Problem:** Which durable KV engine backs Phase 1?
- **Candidates:** redb (chosen), RocksDB, custom LSM, Fjall, sled.
- **Advantages of redb:** no C++ build; ACID + MVCC; minimal ops; single file.
- **Disadvantages of redb:** moderate B-tree write throughput; single-writer concurrency; a
  smaller maintainer base than RocksDB.
- **Performance implications:** reads and range scans are strong; write throughput is "good
  enough" and must be measured under ReduntDB's versioned workload; if write amplification
  proves too high, swap via the trait.
- **Operational implications:** simplest possible operations (one file, no compaction
  daemon); fits the shard-per-core single-writer-per-shard model (ADR-008).
- **Recommended approach:** redb behind the `StorageEngine` trait.
- **Confidence:** medium-high (matching ADR-001).
- **Status:** **Provisional**.

## 5. Mapping logical records onto the KV substrate

Two concerns: **(a)** where record *versions* live (MVCC chains), and **(b)** the namespacing
of different logical objects (records, indexes, overflow, catalog).

### 5.1 Logical table ↔ physical table_id

Both **ordinary tables** and **physical projections** are given a `table_id` and store
records with the same primitives (overview §3.1; `PLAN.md` §9.1). The storage layer does
**not** distinguish them; the difference is *who writes* the records (the app vs. the
projection engine, ADR-006).

### 5.2 Key spaces (namespaced by a 1-byte prefix)

| Prefix | Key space | Key layout | Value |
|---|---|---|---|
| `0x01` | Record versions | `'R' + varint(table_id) + 16B record_id + BE64-inverted(commit_ts)` | encoded record (`record-format.md`) or tombstone |
| `0x02` | Index entries | `'I' + varint(index_id) + IndexKey + 16B record_id` | index value (or empty) |
| `0x03` | Overflow fragments | `'O' + varint(table_id) + 16B record_id + varint(record_version) + varint(column_id) + varint(fragment#)` | raw bytes |
| `0x04` | Catalog | `'C' + varint(entity) + name/`id`` | schema/index/projection metadata |

### 5.3 MVCC version chains

Per ADR-005, versions are tagged by `CommitTs` and tombstones mark deletes. The recommended
layout puts **all versions of a record in the key**, under a shared
`(table_id, record_id)` prefix:

```
prefix (table_id, record_id) ─┬─ commit_ts=300  → newest version   } prefix scan,
                              ├─ commit_ts=200  → older version     } newest-first
                              └─ commit_ts=100  → oldest version    }
```

- The `commit_ts` component is a **fixed-width 8-byte big-endian `u64` with all bytes
  bitwise-inverted** (`BE64-inverted`), so the **newest** version sorts **first** within the
  prefix.
- **Why not `desc(varint(commit_ts))`:** LEB128 varints are **not** lexicographically
  order-preserving (`16384` → `80 80 01` sorts *before* `16383` → `FF 7F`), so inverting a
  varint does **not** yield descending numeric order — it silently returned the wrong "latest"
  version. A fixed-width big-endian integer *is* order-preserving, and inverting it gives exact
  descending order. The full rationale, counterexamples, and the property test that pins it are
  in **ADR-009**.
- **Latest read:** take the first entry of the prefix.
- **Snapshot read at `S`:** forward-scan the prefix and take the first version with
  `commit_ts <= S`; at most a handful of entries.
- **Delete:** append a new version with the tombstone flag; it is visible to snapshots at or
  after its `CommitTs`.
- **Reclamation:** versions below the oldest active snapshot become GC-eligible (see §6).

Alternatives considered: (i) an in-record linked list of versions (pointer chasing; rejected —
poor locality, hard to GC); (ii) a separate "latest pointer" per record (extra writes;
rejected for Phase 1). The key-embedded chain is the simplest and composes with prefix scans.

### 5.4 Decision SE-2 — version-chain key layout

- **Problem:** Where to store multiple MVCC versions of one record?
- **Candidates:** (a) versions in the key under a record prefix (chosen); (b) in-record
  version list; (c) separate latest-pointer + version store.
- **Advantages (a):** snapshot read is one prefix scan; newest-first is free; no pointer
  chasing; GC is a prefix range delete.
- **Disadvantages (a):** many versions ⇒ more keys and more GC; every version key carries a
  fixed **8-byte** `commit_ts` component (larger than a varint would be, but required for exact
  ordering — ADR-009).
- **Performance implications:** excellent read locality and predictable snapshot reads; write
  cost is one new key per commit (plus index keys).
- **Operational implications:** GC must run or version keys accumulate; GC horizon depends on
  the oldest active snapshot.
- **Recommended approach:** (a).
- **Confidence:** medium-high.
- **Status:** **Provisional** — must be validated by Experiments 1 and 3.

## 6. Compaction, background maintenance, and write amplification

### 6.1 What each substrate does on its own

- **redb (COW B-tree):** no LSM compaction; frees/reuses pages via commit; touch points are
  the page cache and checkpoints. This is why it is operationally simple.
- **RocksDB / Fjall / custom LSM:** continuous **background compaction**; levels merge
  SSTables; the cost is CPU/IO and **write amplification**, with a large tuning surface.
  Confirmed structurally in `storage-engine-comparison.md` §4.

### 6.2 What ReduntDB must do regardless of substrate

1. **MVCC garbage collection** — drop versions with `CommitTs < oldest_active_snapshot`
   (prefix range delete). Without this, version chains grow unboundedly.
2. **Index entry GC** — remove index entries for versions that GC removes; keep hash/ordered
   index entries consistent with the GC horizon.
3. **Overflow fragment reclamation** — reclaim out-of-line value fragments orphaned when a
   record version is superseded (`record-format.md` §8).
4. **Tombstone reaping** — drop tombstones once no snapshot can see the last live version.
5. **Checkpoint / snapshot maintenance** — coordinate with replication (ADR-007) and recovery.

### 6.3 Write amplification — sources to measure

| Source | Notes |
|---|---|
| Record version write (+ WAL) | one new key per commit; append-like |
| Index maintenance | one entry write per index per covered column change — **multiplies with index count** |
| Substrate-internal | LSM levels (RocksDB/Fjall) or COW page rewrites (redb) |
| Overflow | value larger than the record path is written twice (inline ref + overflow region) |
| GC | reclamation rewrites/removes pages (COW) or compaction (LSM) |

**Design guidance:** keep the number of actively-maintained indexes bounded per table; prefer
composite/covering indexes over many single-column ones; batch index updates inside the same
atomic commit as the record write.

### 6.4 Decision SE-3 — write amplification control

- **Problem:** ReduntDB versioned writes + index updates can inflate write cost.
- **Candidates:** (a) accept a substrate's default amplification; (b) bound index count and
  batch index updates in-commit; (c) design a bespoke log-structured record log now.
- **Advantages (b):** simple, measurable, uses the substrate's atomic batch; no custom engine.
- **Disadvantages (b):** constrains schema/index design; does not remove substrate-level LSM
  amplification if such an engine is later chosen.
- **Performance implications:** must be **measured** under the versioned workload (§12 of
  `PLAN.md`); comparisons must use equivalent durability settings.
- **Operational implications:** IO budget and GC scheduling become operational concerns.
- **Recommended approach:** (b) for Phase 1; (c) only if measurements prove it necessary
  (`PLAN.md` §14 forbids that without comparison).
- **Confidence:** medium.
- **Status:** **Provisional**.

## 7. Tables and projections use the same primitives

- A physical projection is materialized as **records under its own `table_id`**, written by
  the projection engine (ADR-006) and indexed like any table.
- Source records remain **authoritative**; projections are derived read models with an
  explicit consistency contract (ATOMIC / ASYNC / DEFERRED).
- Because both are "tables" to the storage engine, index maintenance, MVCC versioning,
  overflow, and GC apply uniformly. This is the concrete meaning of "the storage engine does
  not know whether a record belongs to an ordinary table or a projection" (`PLAN.md` §9.1).

### 7.1 Relationship between redb durability and ReduntDB's own WAL

ADR-005 specifies a ReduntDB WAL with length-prefixed, CRC-protected frames and torn-tail
recovery. The substrate (redb) also provides its own durability. The **layering is an open
question** (§8): ReduntDB's logical WAL / commit log is needed for **replication and
projection change events** regardless of substrate; whether it *also* serves as the primary
durability mechanism, or delegates to the substrate, must be decided by Experiment 3 before
Phase 1. Until then, no durability claim should be made beyond what is actually implemented
(ADR-005 guarantee-documentation rule).

## 8. Facts, assumptions, recommendations, and open questions

### 8.1 Facts / assumptions / recommendations

- **Facts (ADR-001):** the substrate is behind a `StorageEngine`/`Store` trait; Phase 1
  recommendation is redb; RocksDB and a custom LSM are evaluated alternatives.
- **Assumptions:** redb's snapshot + atomic batch suffice for the ADR-005 snapshot-isolation
  design; B-tree write throughput is adequate for Phase 1 validation; single-writer-per-shard
  (redb) matches shard-per-core (ADR-008).
- **Recommendations:** keep the trait minimal; embed MVCC versions in the key; GC on the
  oldest-snapshot horizon; keep indexes bounded; defer any custom engine.

### 8.2 Open questions (with confidence in the current answer)

| # | Question | Current answer | Confidence |
|---|---|---|---|
| 1 | redb vs. LSM for Phase 1? | redb | Medium-high |
| 2 | Does redb's durability replace a ReduntDB WAL, or complement it? | Complement (WAL for replication/projections) | Low |
| 3 | Version chain in key vs. latest-pointer? | In key | Medium-high |
| 4 | One substrate instance per shard, or shared? | Per shard (ADR-008) | Medium |
| 5 | GC cadence and trigger (time/snapshot horizon/size)? | Horizon-driven, batched | Low |
| 6 | Overflow in the same KV space vs. a separate store? | Same space, `0x03` prefix | Low |
| 7 | Prefix-per-category vs. a single namespace? | Single namespace, 1-byte prefixes | Medium |
| 8 | Will B-tree write amplification force an LSM in Phase 1? | Unknown — measure | Low |

> Low-confidence answers are explicitly **provisional**; they are the inputs to Experiments 1
> (record storage) and 3 (transaction/WAL), and to `docs/plans/benchmarks/*`.

## 9. Proposed crate boundary

Per `PLAN.md` §10.2, the substrate boundary lives in `redunt-storage`, with `redunt-wal`
separate:

```
redunt-record   (logical record + ADR-003 codec)
redunt-storage  (StorageEngine trait + redb backend + alternative backends)
redunt-wal      (logical WAL / commit log; replication + projection change events)
redunt-index    (ADR-004 structures over redunt-storage)
redunt-tx       (ADR-005 MVCC + snapshot isolation over redunt-storage/redunt-wal)
```

Crate boundaries are **provisional** and must be validated against actual coupling, per
`PLAN.md` §10.2 ("avoid excessive fragmentation").

## 10. Finality

**This entire document is provisional.** The overview classes ADR-001 as *Provisional*.
Nothing here should be treated as final until the Phase-0 experiments and benchmarks produce
measured evidence. In particular, the substrate choice (§4) may change if measured write
amplification on redb exceeds the threshold the record-storage experiment defines.

## References

- ADR-001 Storage engine — `docs/plans/decisions/ADR-001-storage-engine.md`.
- `docs/inspirations/storage-engine-comparison.md` — candidate substrates and rationale.
- ReduntDB canonical overview §3.1, §3.4, §3.5 — `docs/plans/architecture/reduntdb-overview.md`.
- `record-format.md` (this directory) — physical record encoding.
- `data-model.md` (this directory) — logical model.
- ADR-004 Indexing — `docs/plans/decisions/ADR-004-indexing.md`.
- ADR-005 Transaction model — `docs/plans/decisions/ADR-005-transaction-model.md`.
- `PLAN.md` §9 (storage engine), §11 Exp.1/Exp.3, §13 (questions), §14 (constraints).
- redb — pure-Rust embedded key-value store. https://github.com/cberner/redb
- RocksDB — LSM storage engine. https://github.com/facebook/rocksdb
- Fjall — pure-Rust LSM store. https://github.com/fjall-rs/fjall
- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
