# ADR-001: Storage Engine Selection and the `StorageEngine` / `Store` Trait

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-001 |
| Title | Storage engine selection and the pluggable `StorageEngine` / `Store` trait |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-003 (record format), ADR-004 (indexing), ADR-005 (transactions), ADR-007 (partitioning), ADR-008 (concurrency) |
| Supersedes | — |

## Context / Problem

ReduntDB needs a durable, **ordered**, **transactional** key-value substrate to store (a) MVCC
record versions, (b) index entries, (c) overflow fragments, and (d) catalog metadata. The
logical record model (`data-model.md`), the physical record encoding (`record-format.md`), and
the canonical `IndexKey` contract (ADR-004) must be **independent of the physical substrate**
(overview §3.1). Two questions must be answered:

1. Should the substrate be accessed through a trait boundary, or hard-coded?
2. Which engine backs Phase 1, and which alternatives are kept alive?

Selection criteria, in priority order (from `storage-engine-comparison.md` §1): low operational
complexity; ACID + MVCC compatible with ADR-005 snapshot isolation; Rust/build simplicity (no
C++ toolchain); good-enough read/write throughput without blocking a later LSM swap; and
**correctness over benchmark numbers** (never claim guarantees the engine does not provide).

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

## Decision

1. Adopt a minimal pluggable **`StorageEngine` / `Store` trait** as the swap boundary. The
   trait exposes: `get`/`put`, ordered range/prefix iteration, an atomic multi-key batch within
   one commit, snapshot read at a `CommitTs`, a durable commit/flush primitive, and basic size
   statistics.
2. For **Phase 1**, the durable single-node substrate is **redb** — a pure-Rust, ACID,
   copy-on-write B-tree key-value store.
3. **RocksDB** (LSM) and a **custom LSM** are **evaluated alternatives**, not chosen for Phase
   1. **Fjall** (pure-Rust LSM) and **sled** are also evaluated and kept as experiment
   backends.

## Candidate Approaches Considered

### A1. Substrate abstraction shape

| Candidate | Description |
|-----------|-------------|
| (a) Hard-code one engine | Call redb directly from every layer; no trait. |
| (b) Trait boundary, one primary impl + alternatives | `StorageEngine` trait; redb is the Phase 1 impl; other backends plug in. **Recommended.** |
| (c) Full dynamic plugin system | Runtime-loaded engines (dylib, ABI stability). |

### A2. Phase 1 engine

| Candidate | Language | Structure | Notes |
|-----------|----------|-----------|-------|
| **redb** | Pure Rust | COW B-tree | ACID, MVCC snapshot reads, single file, few knobs. **Recommended.** |
| RocksDB | C++ (+ binder) | LSM-tree | Best-in-class write throughput; heavy ops + C++ toolchain. |
| Custom LSM | Rust | LSM-tree | Max control; very high cost; forbidden without comparison first. |
| Fjall | Pure Rust | Leveled LSM | Viable LSM experiment backend. |
| sled | Pure Rust | Log/COW B-tree | Stability caveat; verify before use. |
| Custom B-tree | Rust | B-tree/B+tree | Max control; high cost. |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **redb (b)** | No C++ toolchain; easy cross-compilation/CI; real ACID + MVCC snapshots; no compaction daemon to tune; single file to back up; ordered iterator sufficient for ADR-004 | B-tree write path less write-optimized than an LSM; single-writer concurrency; smaller maintainer base than RocksDB |
| **RocksDB** | Highest write throughput (batched/LSM); mature, very tunable; strong range scans over sorted SSTables | C++ toolchain + `bindgen`/libclang; long builds; continuous compaction ops; higher write amplification; large tuning surface |
| **Custom LSM** | Full control; potentially highest write throughput; no dependency | Very high engineering + correctness cost; `PLAN.md` §14 forbids writing one without comparing existing engines; easiest way to build a subtly incorrect storage layer — **deferred** |
| **Fjall** | Pure Rust LSM; good write throughput | LSM compaction/write-amplification cost; not the default |
| **sled** | Pure Rust; ergonomic API | Published stability caveat; must be verified before any use |
| **Trait (a)/(c)** | — / maximum flexibility | (a) welds all layers to one engine; (c) ABI/plugin complexity far exceeds Phase 0 need |

## Performance Implications

- **Reads / range scans:** B-tree (redb) gives in-order traversal with predictable locality;
  LSM (RocksDB/Fjall) adds bloom filters + block cache for random reads.
- **Writes:** LSM engines win on write-heavy workloads (memtable + sequential flush) at the
  cost of write amplification and compaction CPU/IO; B-trees pay more per in-place logical
  update but avoid a background compaction daemon.
- **ReduntDB's workload is versioned and append-like** (new record version + WAL + index
  updates, ADR-005), which structurally favors LSM strengths — this is precisely why the trait
  must allow swapping to RocksDB or an LSM later.
- A well-designed trait over an ordered KV should be **zero-cost to a monomorphized**
  implementation; avoid `dyn` on the hot path and make batch/range operations first-class.
- No throughput numbers are claimed here; engine throughput for ReduntDB's workload is a
  Phase 0 §12 benchmark deliverable and must not be invented.

## Operational Implications

- redb yields the simplest operations: one file, no compaction daemon, predictable recovery,
  fits the shard-per-core single-writer-per-shard model (ADR-008).
- The trait doubles as a **maintenance-risk boundary**: if redb's maintainer base changes, an
  alternative backend can replace it without touching the logical record/index layers.
- The trait must **expose the durability/consistency guarantees it actually provides** (ADR-005
  guarantee-documentation rule) so callers never assume more than the engine delivers.
- LSM alternatives add operational burden (compaction tuning, disk-space headroom, IO
  scheduling) that Phase 0 explicitly wants to avoid while the logical model is unvalidated.

## Recommendation and Rationale

Adopt **(b) trait boundary + redb**:

1. **Pure Rust → no C++ toolchain**, trivial CI and cross-compilation (top-line rationale).
2. **Real ACID + MVCC** compatible with the ADR-005 snapshot-isolation target; we build on the
   engine's snapshots instead of reimplementing them.
3. **Low operational complexity** (overview §1.2): no compaction daemon, single file,
   predictable recovery.
4. **Ordered KV with a clean iterator** — sufficient for the ordered-index/range-scan needs of
   ADR-004.

Accepted trade-offs: a copy-on-write B-tree is less write-optimized than an LSM; the trait must
permit a later swap. Why **not RocksDB** for Phase 1: its C++ build dependency, tuning surface,
write amplification, and compaction operations are exactly the costs Phase 0 avoids. Why **not a
custom engine**: §14 forbids a custom LSM without comparison; a custom engine is deferred until
measured evidence shows existing engines cannot meet a specific, quantified requirement.

## Confidence Level

**Medium-High.** Justification: the trait decision (b) is High confidence — it is the standard,
low-risk way to keep the logical model substrate-independent and is validated by ADR-004/005
needs. The *engine choice* is Medium-High: redb's ACID/MVCC/pure-Rust properties are factual,
but its B-tree write throughput under ReduntDB's versioned workload is **not yet measured**, and
redb has a smaller maintainer base than RocksDB. Both uncertainties are resolved by Experiment 1
and Experiment 3 plus the §12 benchmarks.

## Evidence and References

- `docs/inspirations/storage-engine-comparison.md` §3–§5 (engine fundamentals, structural
  performance expectations, recommendation) — the decision-support doc for this ADR.
- `docs/plans/architecture/storage-engine.md` §3–§6 (trait capabilities, redb rationale, alternatives,
  MVCC key layout, write-amplification sources).
- redb design (single-file, COW B-tree, ACID) — see repository below.
- LSM-tree structural behavior — O'Neil et al. 1996.
- MVCC / snapshot isolation — Berenson et al., SIGMOD 1995.
- All performance cells in the research doc are **structural expectations, not measurements**
  (stated explicitly there); ReduntDB must not advertise them as results.

## Finality and Revisit Triggers

**Provisional.** Revisit (i.e., reconsider the substrate, not necessarily the trait) when any of:

- Experiment 1 / §12 benchmarks show redb **write amplification or write throughput** on the
  versioned record workload exceeds the threshold the record-storage experiment defines.
- redb's single-writer-per-shard constraint cannot be reconciled with the ADR-008 shard model.
- redb maintenance/stability degrades (maintainer activity stops; a security issue is
  unaddressed).
- A workload profile emerges where an LSM's write throughput is decisive and cannot be matched
  by batched B-tree commits.
- No benchmark may be quoted as fact until reproduced per `docs/plans/benchmarks/*`.

## Consequences

**Positive:** the logical record/index/transaction layers stay portable; Phase 1 ships with the
smallest possible operational footprint; swapping the substrate is a backend change, not a
rewrite; the trait is also a maintenance-risk hedge.

**Negative:** an abstraction boundary can accidentally hide engine capabilities (snapshots,
prefix scans, atomic batches) the upper layers need; a B-tree write path may cap Phase 1 write
throughput; keeping alternatives alive implies some integration/testing cost.

## References

- O'Neil, P. et al. *The Log-Structured Merge-Tree (LSM-Tree).* Acta Informatica, 1996.
  https://www.cs.umb.edu/~poneil/lsmtree.pdf
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- redb — pure-Rust embedded key-value store. https://github.com/cberner/redb
- RocksDB — LSM storage engine. https://github.com/facebook/rocksdb and https://rocksdb.org/
- rust-rocksdb — Rust bindings for RocksDB. https://github.com/rust-rocksdb/rust-rocksdb
- Fjall — pure-Rust LSM-based embeddable key-value store. https://github.com/fjall-rs/fjall
- sled — embedded Rust database. https://github.com/spacejam/sled
- Comer, D. *The Ubiquitous B-Tree.* ACM Computing Surveys, 1979.
  https://dl.acm.org/doi/10.1145/356770.356776
- ReduntDB canonical overview §1.2, §3.1 — `docs/plans/architecture/reduntdb-overview.md`.
- `PLAN.md` §9 (storage engine), §11 (Experiments 1 and 3), §13 (questions), §14 (constraints).
