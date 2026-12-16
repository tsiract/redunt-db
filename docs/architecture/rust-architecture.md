# ReduntDB — Rust Architecture

> **Status: Phase 0 — provisional.** This document must remain consistent with the
> canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008). Where it disagrees,
> the overview wins and the disagreement must be raised as a change request.
>
> This document covers the **workspace shape**, the **shard-per-core execution model**
> (ADR-008), the **dependency evaluation**, the **development standards** (§16), and the
> **Makefile contract** (§16). No Rust is written yet; this is the plan the prototypes
> and Phase 1 will follow.

---

## 1. Principle: a modular monolith, not microservices

**Facts (canonical):**

- ADR-008 mandates a **modular monolith**: one process, one deployable, internally
  partitioned into crates/modules with explicit boundaries.
- `PLAN.md` §14 forbids introducing **microservices** and **unnecessary networking
  layers**. There is **no mandatory network hop between query and storage** in Phase 1.
- Crates are a **compile-time and ownership** boundary, not a deployment boundary.

The goal is to get the *design* benefits of separation (clear interfaces, testable
subsystems, no cyclic dependencies) without the *operational* cost of distributed
processes. In-process calls; no serialization on the internal hot path.

---

## 2. Workspace layout (minimal set)

Validated against the `PLAN.md` §10.2 candidate list, trimmed to a coherent minimal set.
This tree is illustrative ASCII — **[the workspace does not exist yet]**.

```
reduntdb/
├── Cargo.toml                 # workspace manifest (members = crates/*)
├── Makefile                   # dev/kill/check/test/bench/clean (§7)
├── README.md  TASKS.md  .checkpoint.md   PLAN.md
├── docs/                      # research/, architecture/, decisions/, experiments/, benchmarks/
├── crates/
│   ├── redunt-core/           # IDs, typed values, schema, record encoding, errors, traits
│   ├── redunt-storage/        # StorageEngine trait, redb binding, WAL, MVCC, tx, catalog
│   ├── redunt-index/          # Index trait, HashIndex, OrderedIndex, canonical IndexKey
│   ├── redunt-query/          # filter/sort/aggregate, SQL parsing, query-backed execution
│   ├── redunt-projection/     # lineage, dependency registry, backfill, incremental maintain
│   ├── redunt-partition/      # virtual partitions, placement, epochs/fencing, routing
│   ├── redunt-server/         # binary entry point: wire server, config, lifecycle, shards
│   └── redunt-bench/          # criterion benches + comparison harnesses
├── examples/                  # small runnable examples
└── benchmarks/                # (optional) fixtures/datasets for benches
```

**Fact:** eight crates is the *target ceiling*. Fewer is better if a boundary does not
earn its keep (see §3 merges).

---

## 3. Crate boundaries and justification

Each crate must justify its existence by **(a) a distinct responsibility, (b) a stable
interface used by others, and (c) a reason to compile/test independently**.

| Crate | Responsibility | Why it exists (justification) | Depends on |
|-------|----------------|-------------------------------|------------|
| `redunt-core` | Record IDs (UUIDv7), typed field/`Value` model, schema, compact binary record encode/decode (ADR-003), structured error types, core traits | The vocabulary every other crate speaks. Stable, dependency-light, pure logic — the most testable and most reusable layer. | minimal |
| `redunt-storage` | `StorageEngine`/`Store` trait, redb binding (ADR-001), WAL, MVCC version chains + OCC → snapshot isolation (ADR-005), catalog/persistence | The durability + transaction core. Owns the substrate boundary so the engine can be swapped (redb → RocksDB/LSM) without touching logic above. | `redunt-core` |
| `redunt-index` | `Index` trait, `HashIndex`, `OrderedIndex`, the canonical order-preserving `IndexKey` (ADR-004) | Indexes are first-class, independent structures (canonical principle #11). Isolating them keeps index algorithms testable and lets the storage crate stay index-agnostic. | `redunt-core`, `redunt-storage` |
| `redunt-query` | Filtering, sorting, aggregation, keyset pagination, limits/timeouts, SQL parsing, query-backed-field execution (`QUERY MIMIC`) | Query execution + the "relational-ish but not JOIN-first" surface. Separate because it is the one crate that may pull a parser (`sqlparser`/`pest`) and it has its own execution-plan concepts. | `redunt-core`, `redunt-index` |
| `redunt-projection` | Projection declaration, column lineage, dependency registry, backfill, incremental maintenance (ATOMIC/ASYNC/DEFERRED), lag tracking (ADR-006) | ReduntDB's **defining feature**. Large, distinct, heavily tested; keeping it separate keeps `redunt-storage` and `redunt-query` focused. | `redunt-core`, `redunt-storage`, `redunt-index` |
| `redunt-partition` | Virtual partition model, stable hashing, partition map, ownership epochs/fencing tokens, routing (ADR-007) | The distribution seam. Isolating it lets partitioning be simulated/tested without real nodes (Exp. 7) and keeps identity/routing/location separate. | `redunt-core` |
| `redunt-server` | Binary: config, shard-per-core runtime setup, wire/protocol server, lifecycle, wiring all subsystems | The composition root. The only crate that is an application; everything else is a library. | all of the above |
| `redunt-bench` | Criterion benches, cross-engine comparison harnesses, benchmark fixtures | Benchmarks must be reproducible and must not pollute production crates with `dev-dependencies` churn. Separate keeps `cargo bench` honest. | all of the above (dev) |

**Rule:** a crate may depend only on crates "below" it in this order; no cycles. If a
proposed dependency would create a cycle, the boundary is wrong.

---

## 4. Merges: what does NOT get its own crate (and why)

The §10.2 candidate list included `redunt-types`, `redunt-catalog`, `redunt-record`,
`redunt-schema`, `redunt-tx`, `redunt-wal`, `redunt-replication`, `redunt-cluster`,
`redunt-router`. These are **folded** to avoid excessive fragmentation (an explicit
`PLAN.md` §10.2 warning):

| Candidate crate | Folded into | Rationale |
|-----------------|-------------|-----------|
| `redunt-types` | `redunt-core` | ID/value/schema *are* the core vocabulary; a separate crate adds indirection with no independent consumer. |
| `redunt-schema` | `redunt-core` | Schema evolution is a property of records; it belongs beside the record/field model, not in its own crate. |
| `redunt-record` | `redunt-core` | Encoding/decoding of records is core; keeps core the single home of the logical record model (ADR-003). |
| `redunt-catalog` | `redunt-storage` | The catalog is persisted metadata; it is inseparable from how storage durably stores/reads it. Splitting risks a metadata/storage impedance cycle. |
| `redunt-tx` | `redunt-storage` | Transactions are defined by WAL + MVCC + the substrate (ADR-005). A separate `tx` crate would immediately re-import storage internals → cycle. Keep them together but as **distinct modules** inside `redunt-storage` (`storage::wal`, `storage::mvcc`, `storage::tx`). |
| `redunt-wal` | `redunt-storage` | The WAL is the substrate's durability mechanism; same reasoning as `redunt-tx`. |
| `redunt-replication` | `redunt-partition` (Phase 1) / `redunt-server` | Phase 0 does not build replication (Exp. 8 is a feasibility test). When built, per-partition Raft is a property of partitions; it lives with `redunt-partition` (group membership) and `redunt-server` (runtime). **Not a Phase 0/1 crate.** |
| `redunt-cluster` | `redunt-partition` (control-plane bits) / `redunt-server` | Cluster metadata/placement is control-plane; in Phase 1 it is small and belongs near partitioning, not as its own crate. |
| `redunt-router` | `redunt-partition` | Routing (key → virtual partition → owner) is the partition layer's job (ADR-007). A separate router is premature. |

**Recommendation (confidence: high):** ship the **8-crate** set. If any of the folds
later proves it has an independent consumer and interface (e.g. replication becomes a
substantial subsystem), *promote* it then — do not pre-split.

---

## 5. Shard-per-core execution model (ADR-008)

**Facts (canonical):** one shard per core; shared-nothing; synchronous local execution;
async (Tokio) only for network/IO/coordination; bounded cross-shard queues; batch
processing; NUMA-aware placement.

### 5.1 Topology

```
Database process (one OS process, one modular monolith)
  │
  ├── async runtime (Tokio): networking, timers, IO, cross-node coordination
  │        │  bounded channel per shard
  │        v
  ├── Shard 0  (pinned to Core 0)   ── owns: local partitions, cache, indexes, state
  ├── Shard 1  (pinned to Core 1)   ── owns: local partitions, cache, indexes, state
  ├── Shard 2  (pinned to Core 2)   ── owns: local partitions, cache, indexes, state
  └── ... one shard per available core
        shards never share mutable state; they talk via bounded message queues
```

### 5.2 Rules

- **One shard owns a partition's mutable state.** A partition (and its indexes/cache)
  is owned by exactly one shard; a request for that partition is executed on that shard.
  No locks guard hot data because there is no sharing.
- **CPU affinity.** Each shard is **pinned** to a core (`core_affinity`/`sched_setaffinity`);
  the scheduler must not migrate a shard's hot tasks. This preserves cache locality and
  NUMA locality (ADR-008, ScyllaDB model).
- **Memory ownership.** Prefer per-shard allocators/arenas over one globally contended
  heap; avoid sharing mutable data across shards. Cross-shard data is passed **by
  message/value**, not by shared reference.
- **Bounded cross-shard queues.** Shard-to-shard and runtime-to-shard handoffs use
  **bounded** channels (backpressure), never unbounded ones. A full queue slows the
  producer, it does not grow memory without limit.
- **Batch processing.** Factor syscalls/fsync/lock-free queue drains into batches to
  amortize per-op overhead (ADR-008 "batch processing").
- **Synchronous local execution; async only at the boundary.** Storage operations run
  **synchronously on the shard's thread**. `async`/Tokio is used only for network, disk
  IO offload, timers, and cross-node/cross-shard coordination. **Never** spawn an async
  task per tiny storage op (ADR-008).
- **NUMA awareness.** On multi-socket hosts, place a shard's cores, memory, and owned
  partitions on the same NUMA node where possible; avoid cross-socket traffic on the
  hot path.

### 5.3 Why this model

Research-validated (ScyllaDB): eliminating shared mutable state removes lock contention
and cache-line bouncing, so throughput grows with cores instead of plateauing. The
present risk is that a long task on a shard blocks that core (Seastar's cooperative
scheduling hazard) — so **per-shard work must be bounded**, and heavy background work
(compaction, large backfills, snapshot transfer) must be scheduled carefully.

```
request ──► runtime ──(bounded)──► owning shard ──► sync local exec ──► reply
                                        │
                                        └─(bounded)─► other shard (cross-partition work)
```

---

## 6. Dependency evaluation

For **each** dependency: role, trade-off, and whether it is a **Phase 0/1 need**.
Maintenance caveats are stated as **"verify before adoption"** — crate maintenance,
license, and feature fit must be re-checked at the time of use.

| Dependency | Role | Trade-off | Phase 0/1 need | Maintenance caveat |
|------------|------|-----------|----------------|--------------------|
| **Tokio** | Async runtime for network/IO/coordination (ADR-008 boundary) | De-facto standard, feature-rich; async infects call sites and can be misused as "async everywhere" | **Yes (Phase 1)** | Widely maintained (tokio-rs); pin and re-verify. |
| **Crossbeam** | Lock-free/bounded queues, scoped threads, EBR (cross-shard channels) | Excellent for bounded queues; low-level, easy to misuse | **Yes** | Mature, low churn; verify-before-adoption. |
| **Rayon** | Parallel iterators for **offline/batch** work (backfill, rebuild, benchmarks) | Great for data-parallel batch jobs; **must not** replace the shard-per-core model on the hot path | **Yes (offline only)** | Well maintained; keep off the request path. |
| **bytes** | Zero-copy `Bytes`/`BytesMut` buffers for wire + logs | Avoids copies on IO paths; can blur ownership | **Yes** | tokio-rs maintained; verify. |
| **serde** | Serialization framework (config, catalog, protocol DTOs) | Ubiquitous; derive adds compile time; not for the hot record path (ADR-003 uses a custom binary encoding) | **Yes (boundaries only)** | Very standard; verify. |
| **serde_json** | JSON (de)serialization for the bounded `JSON(n)` field type | Convenient; slow/allocating — acceptable only because JSON is a **bounded** field, never the record encoding | **Yes (bounded use)** | Standard; verify. |
| **uuid** | UUIDv7 generation/parse (ADR-002) | Standard, correct; confirm v7 support and sorting helpers | **Yes (final)** | Widely used; verify v7 API. |
| **sqlparser** | SQL surface parsing (filters/sort/DDL), not JOIN-first planning | Broad SQL coverage; it is a *parser*, not a planner — we build our own planning | **Phase 1 (maybe Phase 0)** | Community-maintained; verify coverage/license. |
| **pest** | PEG parser generator (alternative to sqlparser / for projection DSL) | Readable grammar; generated parser adds build step | **Only if needed** | Maintained; verify. |
| **nom** | Parser combinators (alternative) | Zero-copy, fast; combinators can get cryptic | **Only if needed** | Maintained; verify. |
| **RocksDB bindings** (`rust-rocksdb`) | Evaluated LSM substrate alternative (ADR-001) | Best-in-class write throughput; **C++ toolchain, slow builds, write amplification, compaction ops** | **Phase 0 eval / Phase 1 alternative** | Bindings are community-run; **verify** they track your C++ release + license (Apache-2.0/GPLv2). |
| **redb** | Phase 1 durable substrate (ADR-001) | Pure Rust, ACID, MVCC snapshots, low ops; B-tree write path less write-optimized than LSM; single writer | **Yes (Phase 1 choice)** | Smaller maintainer base; the `StorageEngine` trait is the risk boundary; **verify** activity/license (MIT/Apache-2.0). |
| **Fjall** | Evaluated pure-Rust LSM alternative | Pure Rust LSM, simpler than RocksDB; less mature | **Phase 0 eval** | **Verify** stability/API before adoption. |
| **OpenRaft** | Established Raft library for Exp. 8 / replication (ADR-007) | Saves writing consensus; API/model fit must be assessed; async-oriented | **Phase 0 (Exp. 8 feasibility)** | **Verify** maintenance + feature set (pre-vote, snapshots, membership). |
| **Tonic** | gRPC for the wire protocol / internal RPC | Ergonomic gRPC over HTTP/2; pulls a large async stack | **Phase 1** | hyperium-maintained; verify. |
| **Axum** | HTTP framework for admin/health/metrics endpoints | Simple, Tokio-native; not for the DB wire protocol | **Phase 1 (ops surface)** | tokio-rs maintained; verify. |
| **tracing** | Structured, span-based logging/instrumentation | Low overhead, async-aware; needs discipline to avoid hot-path cost | **Yes** | tokio-rs maintained; verify. |
| **metrics** | Facade for counters/gauges/histograms | Decouples emission from exporter; small API | **Yes** | **Verify** activity. |
| **Prometheus exporter** (`metrics-exporter-prometheus`) | Expose metrics for scraping | Standard ops integration; prefer the `metrics`-family exporter over the older client lib | **Phase 1** | **Verify** maintenance of the client crate you choose. |
| **Criterion** | Statistical benchmarking (reproducible results, §12) | Rigorous stats; heavy; not for micro-assertions | **Yes (bench)** | Well maintained; verify. |
| **Proptest** | Property-based testing (encoding round-trips, index invariants) | Finds edge cases unit tests miss; slower; needs shrinking discipline | **Yes (test)** | Maintained; verify. |
| **Miri** | Interpret under-UB detection for unsafe/concurrency code | Catches UB, aliasing, data races in tests; cannot run all deps/FFI | **Yes (CI where feasible)** | rust-lang tool; nightly; verify component availability. |
| **Loom** | Model-checking concurrent data structures | Exhaustively checks interleavings for lock-free code (queues, MVCC); slow, limited scope | **Yes (targeted)** | tokio-rs maintained; use on a few critical structures only. |

**Global guidance:** (1) record license + a recent-activity check for every crate at
adoption time (**verify before adoption**); (2) keep `unsafe` isolated and Miri/Loom
covered; (3) prefer fewer dependencies on the hot path — `redunt-core` should be nearly
dependency-free.

---

## 7. Development standards (`PLAN.md` §16)

- **Strict typing.** Newtypes over primitives for IDs/versions/timestamps; exhaustive
  matches; avoid `String`-typed identifiers across interfaces.
- **No `unwrap()`/`expect()` in production paths.** Use structured errors
  (`thiserror`-style enums) and `?`; reserve `expect` for truly unreachable invariants
  with a message, or for tests/benches. (Confirm the error crate choice — **verify**.)
- **Structured errors.** Library crates expose typed errors; `redunt-server` maps them
  to wire/protocol responses. No stringly-typed errors across crate boundaries.
- **Unit + integration tests.** Unit tests per module; integration tests across crate
  boundaries (e.g. source write → projection update). Property tests for codecs and
  index invariants.
- **No fake implementations.** Do not stub critical functionality with a TODO and call
  it done; `PLAN.md` §16: "Do not leave critical functionality as TODOs or fake
  implementations."
- **Clearly identify prototype limitations.** Every prototype/experiment must state
  exactly which guarantees it provides and which it does not (ADR-005 guarantee rule).
- **Modular and maintainable.** Boundaries as in §3; no cyclic deps; document non-obvious
  invariants in code comments only where the invariant is load-bearing.

---

## 8. Makefile contract (`PLAN.md` §16)

Required targets and their guarantees:

| Target | Behaviour |
|--------|-----------|
| `make dev` | **Must call `make kill` first.** Then starts the development process(es) (e.g. `cargo run` for `redunt-server`, any watchers). Idempotent: safe to re-run. |
| `make kill` | Terminates processes started by development commands. Must not kill unrelated/system processes. Tolerant of "nothing to kill" (exit 0). |
| `make check` | Formatting + linting + type checking + tests: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`. The single CI gate. |
| `make test` | `cargo test` (all crates; unit + integration). |
| `make bench` | `cargo bench` (Criterion; reproducible settings from `docs/benchmarks/methodology.md`). |
| `make clean` | Remove build artifacts (`cargo clean`, temp files/ports from `dev`). |

**Facts:** `make dev` invoking `make kill` first and a green `make check` are hard
requirements from `PLAN.md` §16. **Recommendation:** keep a `set -e`-style strict shell,
document each target in a comment, and make `dev`/`kill` PID-file based so `kill` is
precise rather than pattern-matching process names.

---

## 9. Provisional status and open questions

**Provisional.** The crate set, merges, and dependency choices are Phase 0 proposals;
prototypes will validate them. **Open questions:**

1. **Error crate** — `thiserror` vs hand-rolled enums (**verify**).
2. **Runtime shape** — a single Tokio runtime vs one runtime bridged to shards; how the
   async boundary hands to pinned shards.
3. **Core affinity crate** — `core_affinity` vs direct syscalls (**verify**).
4. **Shard↔partition mapping** — whether a shard owns a contiguous VP range or a hashed
   subset; interaction with group commit.
5. **Crate count** — whether 8 is right, or whether `redunt-query` and
   `redunt-projection` should merge (both consume change events).
6. **Replication crate promotion** — when per-partition Raft becomes substantial enough
   to split out of `redunt-partition`.
7. **Allocator strategy** — per-shard arenas vs a global allocator + thread-local caches;
   measure before committing.
8. **RocksDB vs redb** — re-evaluate after Exp. 1 measurements; the trait boundary is
   the swap point.

---

## References

- Rust API Guidelines. https://rust-lang.github.io/api-guidelines/
- The Rust Performance Book. https://nnethercote.github.io/perf-book/
- Tokio. https://github.com/tokio-rs/tokio · Crossbeam. https://github.com/crossbeam-rs/crossbeam
  · Rayon. https://github.com/rayon-rs/rayon · bytes. https://github.com/tokio-rs/bytes
- serde. https://github.com/serde-rs/serde · serde_json. https://github.com/serde-rs/json
- uuid (UUIDv7). https://github.com/uuid-rs/uuid
- sqlparser-rs. https://github.com/apache/datafusion-sqlparser-rs · pest. https://github.com/pest-parser/pest
  · nom. https://github.com/rust-bakery/nom
- rust-rocksdb. https://github.com/rust-rocksdb/rust-rocksdb · redb. https://github.com/cberner/redb
  · Fjall. https://github.com/fjall-rs/fjall
- OpenRaft. https://github.com/databendlabs/openraft · `etcd-io/raft`. https://github.com/etcd-io/raft
- Tonic. https://github.com/hyperium/tonic · Axum. https://github.com/tokio-rs/axum
- tracing. https://github.com/tokio-rs/tracing · metrics. https://github.com/metrics-rs/metrics
  · metrics-exporter-prometheus. https://github.com/metrics-rs/metrics
- Criterion. https://github.com/bheisler/criterion.rs · Proptest. https://github.com/proptest-rs/proptest
  · Miri. https://github.com/rust-lang/miri · Loom. https://github.com/tokio-rs/loom
- ScyllaDB shard-per-core architecture. https://www.scylladb.com/product/technology/shard-per-core-architecture/
  · Seastar. https://seastar.io/
- Internal: [`reduntdb-overview.md`](./reduntdb-overview.md),
  [`../research/scylladb.md`](../research/scylladb.md),
  [`../research/storage-engine-comparison.md`](../research/storage-engine-comparison.md).
