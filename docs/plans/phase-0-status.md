# ReduntDB — Phase 0 Completeness & Gap Report

_Generated from repo `tsiract/redunt-db` at commit `d77c292` — an early Phase 0 snapshot (superseded; see `TASKS.md` and `.checkpoint.md`)._
_Authoritative spec: `PLAN.md` (1888 lines, sections §1–§19)._

---

## 0. TL;DR

- **Documentation deliverables (A, B, D-methodology, E, F): COMPLETE.**
- **Code deliverable (C — Rust prototypes) and measurement deliverable (D — benchmark results): NOT DONE.**
- **Verdict: Phase 0 is _not_ "fully done."** Per `PLAN.md` §18 (Definition of Success), criteria **4–11** require working Rust code and reproducible measurements and are **unmet**. This is intentional: the current operating directive is *"documentation only, do not start Rust coding yet."*
- The architecture/decisions/research layer is, however, thorough and self-consistent; the remaining work is implementation + measurement, not more analysis.

---

## 1. What ReduntDB is / Phase 0 mission

ReduntDB is an experimental Rust-based database built around a **flat-first** data model
instead of a relational-first one:

- Flat, self-contained records with globally unique IDs (UUIDv7).
- No mandatory foreign keys, referential integrity, normalization, or JOIN-heavy plans.
- First-class **physical projections** (persistent, independently indexed, incrementally
  maintained read models). Sources stay authoritative.
- **Configurable consistency**: source writes transactional; projections atomic / async /
  deferred, each with an explicit, inspectable contract.
- Independent indexes; virtual partitioning; per-partition replication; shard-per-core
  execution.

Phase 0 is **research + architecture + isolated experiments + benchmarks + roadmap** — *not*
a production database. `PLAN.md` §14 lists what Phase 0 must NOT do (no full DB, no full SQL
engine, no custom Raft, no custom LSM without comparison, no microservices, no JSON as
mandatory encoding, no fabricated results, etc.).

---

## 2. Authoritative spec map (`PLAN.md`)

| § | Topic | Relevance to completeness |
|---|-------|---------------------------|
| §1 | Role and mission | context |
| §2 | What ReduntDB is + 15 design principles | context |
| §3 | Research existing systems (8 core) | Deliverable A |
| §3.8 | Additional systems (10) | Deliverable A |
| §4 | Data model | Deliverable B |
| §5 | Physical projections (incl. `REFERENCES`/`VIA`, lineage) | Deliverable B |
| §6 | Transactional model without mandatory relations | Deliverable B |
| §7 | Indexing architecture (17 index types) | Deliverable B |
| §8 | Horizontal scaling / distributed | Deliverable B |
| §9 | Storage engine architecture | Deliverable B |
| §10 | Rust architecture | Deliverable B |
| §11 | **Phase 0 practical coding experiments (Exp 1–8)** | Deliverable C |
| §12 | Performance benchmarking (dimensions, datasets, comparisons) | Deliverable D |
| §13 | Architecture decisions + **37 research questions (Q1–Q37)** | Deliverable E |
| §14 | What Phase 0 must NOT do | constraints |
| §15 | Required documentation (dir structure, references, reproducible instructions) | Deliverable docs |
| §16 | Development standards + required Makefile | engineering |
| §17 | **Phase 0 deliverables A–F** | summary |
| §18 | **Definition of success (13 criteria)** | completeness gate |
| §19 | Execution instructions (10 steps) | process |

---

## 3. Deliverables A–F — status

| Deliverable (`PLAN.md` §17) | Required | Location | Status |
|---|---|---|---|
| **A — Research Report** | Comparison of existing DBs + best concepts to adopt | `docs/inspirations/` (18 system notes + `storage-engine-comparison.md` + `feature-analysis-matrix.md`) | Done |
| **B — Architecture Specification** | Data model, record format, storage, indexing, transactions, projections, query exec, partitioning, replication, concurrency, recovery | `docs/plans/architecture/` (14 docs) | Done |
| **C — Rust Prototypes** | Working sample implementations of highest-risk concepts (Exp 1–8) | `docs/plans/experiments/` (designs only) | Design done · **code NOT started** |
| **D — Benchmark Report** | Actual measurements + reproducible instructions | `docs/plans/benchmarks/` (4 docs) | Methodology done · **results empty (by design)** |
| **E — Architecture Decision Records** | Each decision + alternatives + trade-offs + confidence | `docs/plans/decisions/` (ADR-001..008) | Done |
| **F — Phase 1 Roadmap** | Practical roadmap from prototypes to first functional DB | `docs/plans/architecture/phase-1-roadmap.md` (WS1–WS10) | Done |

---

## 4. Artifact inventory (what exists now)

Two documentation tiers under `docs/` (reorganized from `PLAN.md` §15's literal layout — the
reorg is explicitly allowed by §15's "adjust the document structure" clause):

### `docs/inspirations/` — reference research (20 files)
- Core deep-dives (8): `mongodb.md`, `postgresql.md`, `yugabytedb.md`, `cockroachdb.md`,
  `materialize.md`, `scylladb.md`, `foundationdb.md`, `tikv.md`.
- Additional systems (§3.8) (10): `tidb.md`, `rocksdb.md`, `cassandra.md`, `redis.md`,
  `surrealdb.md`, `ferretdb.md`, `duckdb.md`, `singlestore.md`, `pinot.md`, `clickhouse.md`.
- Substrate comparison: `storage-engine-comparison.md` (redb / RocksDB / Fjall / sled → ADR-001).
- Synthesis: `feature-analysis-matrix.md` — the piece-by-piece cross-system analysis:
  - Part A: 10 cross-cutting matrices (data model/encoding, identifiers, physical storage,
    indexing, transactions, concurrency/execution, distribution, replication/consistency,
    projections/CDC, operations), each row = a mechanism + every system's approach + a
    ReduntDB verdict (Adopt/Adapt/Avoid/Defer).
  - Part B: 12 prose trade-off analyses.
  - Part C: ReduntDB feature inventory (feature → inspiration → deciding record → phase status).
  - Part D: `PLAN.md` §13 **Q1–Q37 traceability** with Resolved/Provisional/Deferred status.
  - Gaps & open questions: ~24 rows with confidence + owning doc/experiment.

### `docs/plans/` — ReduntDB's own material (31 files)
- `README.md` — plans index + master plan (maps deliverables A–F to documents).
- `architecture/` (14): `reduntdb-overview.md` (**canonical**), `data-model.md`,
  `record-format.md`, `storage-engine.md`, `indexing.md`, `transaction-model.md`,
  `projection-engine.md`, `query-execution.md`, `distributed-architecture.md`,
  `partitioning.md`, `replication.md`, `recovery.md`, `rust-architecture.md`,
  `phase-1-roadmap.md`.
- `decisions/` (8): `ADR-001-storage-engine` … `ADR-008-concurrency-model`.
- `experiments/` (8): `record-storage`, `indexing`, `transactions`, `projections`,
  `query-mimic`, `concurrency`, `partitioning`, `replication`.
- `benchmarks/` (4): `methodology.md`, `environment.md`, `results.md` (empty), `conclusions.md` (empty).

### Repo root
- `PLAN.md` (spec), `README.md`, `TASKS.md` (work inventory), `.checkpoint.md`
  (interruption/recovery state), `Makefile` (`dev`/`kill`/`check`/`test`/`bench`/`clean`,
  docs-stage aware), `LICENSE`, `.gitignore`.
- **No `Cargo.toml`, no `crates/`, no Rust code.**

---

## 5. `PLAN.md` section-by-section coverage

| § | Topic | Covering artifact(s) | Status |
|---|-------|----------------------|--------|
| §3 | 8 core systems research | `inspirations/{mongodb,postgresql,yugabytedb,cockroachdb,materialize,scylladb,foundationdb,tikv}.md` + `storage-engine-comparison.md` | Done |
| §3.8 | 10 additional systems | `inspirations/{tidb,rocksdb,cassandra,redis,surrealdb,ferretdb,duckdb,singlestore,pinot,clickhouse}.md` | Done |
| §4 | Data model | `plans/architecture/data-model.md` | Done |
| §5 | Projections (REFERENCES/VIA, lineage, computed/JSON/query-backed) | `plans/architecture/projection-engine.md` (+ ADR-006) | Done |
| §6 | Transactional model | `plans/architecture/transaction-model.md` (+ ADR-005) | Done |
| §7 | Indexing (17 types evaluated) | `plans/architecture/indexing.md` (+ ADR-004) | Done (design; Phase-0 subset scoped) |
| §8 | Horizontal scaling / distributed | `plans/architecture/distributed-architecture.md`, `partitioning.md`, `replication.md` (+ ADR-007) | Done |
| §9 | Storage engine architecture | `plans/architecture/storage-engine.md` (+ ADR-001) | Done |
| §10 | Rust architecture | `plans/architecture/rust-architecture.md` (+ ADR-008) | Done |
| §11 | **Experiments 1–8 (working code)** | designs in `plans/experiments/`; **code absent** | design only |
| §12 | Performance benchmarking | `plans/benchmarks/methodology.md`, `environment.md`; results absent | partial |
| §13 | Decisions + Q1–Q37 | ADR-001..008 + `feature-analysis-matrix.md` Part D | Done |
| §14 | Must-NOT-do constraints | respected across docs (see §8 below) | Done |
| §15 | Required documentation | satisfied + intentionally reorganized (two tiers) | Done |
| §16 | Dev standards + Makefile | `Makefile` present; standards documented; **no code to enforce them yet** | partial |
| §17 | Deliverables A–F | see §3 above | A,B,E,F done; C,D pending |
| §18 | Definition of success | see §6 below | 5/13 met |
| §19 | Execution instructions (Steps 1–10) | Steps 1–6 + 10 done; Steps 7–9 (implement, benchmark, refine) pending | partial |

---

## 6. What's MISSING / not done (the actual gap list)

Ordered by importance:

1. **Deliverable C — all 8 Rust prototypes (the core of Phase 0's "validation").**
   Nothing is implemented. `PLAN.md` §11 requires *independently executable, measurable,
   documented* prototypes for: record storage, indexing, WAL+transactions, projection engine,
   query-backed fields, concurrency, partitioning, replication feasibility. Only the
   *designs* exist.
2. **Deliverable D — real benchmark results.** `benchmarks/results.md` and `conclusions.md`
   are intentionally empty. §12 requires measurements (insert/read/update/delete throughput,
   batch write, random read latency, indexed query latency, range scan, projection maintenance
   throughput, projection lag, WAL throughput, recovery time, index/storage size, memory, CPU,
   allocations, write amplification) reported as p50/p95/p99 + max + throughput, with dataset
   sizes (10k/100k/1M/10M) and fair comparisons vs RocksDB, redb/Fjall, PostgreSQL, MongoDB,
   SQLite, Materialize.
3. **No Rust workspace** (`Cargo.toml`, `crates/`, `rust-toolchain.toml`) — so `make check`
   currently no-ops ("No Cargo.toml found").
4. **`PLAN.md` §18 success criteria 4–11 are unmet** (they explicitly require *working Rust
   code* and *reproducible benchmark results*).
5. **§19 Steps 7–9** (implement prototypes → benchmark → refine architecture from findings)
   are pending.
6. **Minor / optional additions that would strengthen the package:**
   - An explicit **"Definition of Success" checklist doc** mapping §18's 13 criteria to
     evidence (currently spread across `TASKS.md`, `.checkpoint.md`, this report).
   - An explicit **source inventory** doc (§19 Step 2) — sources currently live inside each
     inspiration doc's References + the matrix.
   - An explicit note that `PLAN.md` §15's literal
     `docs/research|architecture|decisions|experiments|benchmarks` tree was reorganized to
     `docs/inspirations` + `docs/plans/*` (permitted by §15).

---

## 7. Definition of Success (`PLAN.md` §18) — checklist

| # | Criterion | Met? | Evidence / gap |
|---|-----------|------|----------------|
| 1 | Understand how relevant DBs work internally | yes | 18 system deep-dives + `feature-analysis-matrix.md` |
| 2 | Identify proven technologies worth reusing | yes | matrix Part C + ADRs (Raft, MVCC/SI, consistent hashing, differential dataflow, LSM) |
| 3 | Defensible architecture for ReduntDB | yes | `plans/architecture/*` + ADR-001..008 |
| 4 | Validate record storage with working Rust code | no | Exp 1 designed only |
| 5 | Validate ≥1 sophisticated indexing strategy | no | Exp 2 designed only |
| 6 | Demonstrate transactional writes + recovery | no | Exp 3 designed only |
| 7 | Demonstrate projection creation + incremental updates | no | Exp 4 designed only |
| 8 | Demonstrate query-backed access to a large collection | no | Exp 5 designed only |
| 9 | Test concurrency + measure scaling | no | Exp 6 designed only |
| 10 | Investigate virtual partitioning + replication | partial | Exp 7/8 designed; partitioning/replication **architecture** fully specified, no prototype |
| 11 | Reproducible benchmark results | no | results.md empty (by design) |
| 12 | Document limitations + unresolved risks | yes | matrix "Gaps", roadmap §5 risk register, `.checkpoint.md` |
| 13 | Realistic Phase 1 implementation plan | yes | `phase-1-roadmap.md` (WS1–WS10, milestones M1–M10, acceptance criteria) |

**Score: 5 met · 1 partial · 7 unmet.** Phase 0 is documentation-complete but not
success-complete.

---

## 8. Constraints (`PLAN.md` §14) — compliance

All respected in the (documentation) work done so far:
- No production DB built. No full SQL engine. No distributed transactions built
  before local model validated (explicitly deferred in ADR-005). No custom Raft
  (established library preferred — OpenRaft / etcd-io/raft, to be verified in Exp 8). No
  custom LSM without comparison (RocksDB/Fjall/sled compared in ADR-001). No microservices
  (modular monolith, ADR-008). JSON is a bounded field type, **not** the mandatory encoding
  (ADR-003). Projections are incremental, not full recompute (ADR-006). No mandatory FKs
  / normalization. Projections support non-synchronous sync modes (ATOMIC/ASYNC/DEFERRED).
  **No fabricated benchmark results** (results files kept empty).

---

## 9. Development standards (`PLAN.md` §16) — compliance

- `Makefile` with `make dev` / `make kill` / `make check` (plus `test`, `bench`, `clean`).
  `make dev` invokes `make kill` first. Currently docs-stage aware (no-op without `Cargo.toml`).
- `.checkpoint.md` maintained as the authoritative interruption/recovery doc.
- `TASKS.md` maintained as the outstanding-work inventory.
- "Strict typing / no unwrap in prod / structured errors / unit+integration tests / no
  fake implementations" — **not yet applicable** (no code). These are acceptance criteria for
  every Phase 1 workstream (roadmap §1: "Always a green `make check`").

---

## 10. Documentation structure note (`PLAN.md` §15)

`PLAN.md` §15 prescribes a literal tree (`docs/research|architecture|decisions|experiments|benchmarks`)
and then says *"Adjust the document structure if research demonstrates a better organization."*
The repo uses a **two-tier** layout instead:
- `docs/inspirations/` = reference material (former `docs/research/`).
- `docs/plans/` = ReduntDB's own material (`architecture/`, `decisions/`, `experiments/`,
  `benchmarks/`) + a master index `docs/plans/README.md`.

Moves were done with `git mv` (history preserved); all relative links rewritten and verified
(0 broken links across `docs/`, `README.md`, `TASKS.md`, `.checkpoint.md`). Every inspiration
doc carries References; benchmark methodology carries the intended reproducible procedure
(actual runs pending).

---

## 11. Canonical decisions recap (ADR-001..008)

| ADR | Decision | Recommendation | Status |
|-----|----------|----------------|--------|
| 001 | Storage engine | Pluggable `StorageEngine` trait; Phase 1 substrate = **redb** (RocksDB / custom LSM evaluated) | Provisional |
| 002 | Record identifiers | **UUIDv7** | Final (Phase 1) |
| 003 | Record format | Compact binary + CRC32; JSON as bounded field type | Provisional |
| 004 | Indexing | Modular `Index` trait; hash + ordered over canonical `IndexKey` | Provisional |
| 005 | Transaction model | MVCC + WAL + OCC → snapshot isolation (single-node first) | Provisional |
| 006 | Projection engine | Declarative + incremental; ATOMIC/ASYNC/DEFERRED | Provisional |
| 007 | Partitioning | Virtual partitions (~4096) + stable hashing + ownership epochs | Provisional |
| 008 | Concurrency | Shard-per-core, shared-nothing; async only at the boundary | Provisional |

---

## 12. Recommended next actions

1. Review/approve the architecture + ADRs (human gate).
2. Scaffold the Rust workspace: `Cargo.toml`, `crates/`, `rust-toolchain.toml`; activate `make check`.
3. Implement **Experiment 1 (record storage)** → 2 (indexing) → 3 (WAL/tx) → 4 (projections)
   → 5 (query-backed fields) → 6 (concurrency) → 7 (partitioning) → 8 (replication feasibility).
4. Populate `benchmarks/results.md` + `conclusions.md` with **real** measurements only
   (p50/p95/p99, throughput, dataset sizes, fair comparisons).
5. Fold experiment findings back into the architecture/ADRs (any disagreement must be raised
   as a change request against `reduntdb-overview.md`).
6. Add a §18 "Definition of Success" evidence checklist.

---

## 13. How to verify the current state

```bash
make check            # docs stage -> "No Cargo.toml found: nothing to check..."
ls docs/inspirations  # 20 reference-research files
ls docs/plans         # README.md + architecture/ decisions/ experiments/ benchmarks/
git log --oneline      # d77c292 (reorg + plans index) ... 0c48ad0, 6e18ac0, b268c98, e096502
```

**Bottom line:** the *thinking* is done and well-organized; the *proof* (Rust prototypes +
real benchmarks) is the entire remaining Phase 0 surface, and it is blocked only by the
current documentation-only directive.
