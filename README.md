# ReduntDB

ReduntDB is an experimental, Rust-based database built around a **flat-first** data
model: flat records with globally unique IDs, sophisticated independent indexes,
first-class **physical projections** (incrementally maintained read models), transactional
writes, and configurable consistency — designed for horizontal scalability from the
start instead of single-node-then-patch-later.

> **Phase 0 status: research and documentation.**
> This repository is currently in Phase 0. It contains the research, architecture
> specification, decision records, experiment designs, and benchmark methodology.
> Runnable Rust prototypes are the next milestone and are **not** present yet.
> No benchmark results are reported until real measurements exist (see
> [`docs/plans/benchmarks/results.md`](docs/plans/benchmarks/results.md)).

## The core idea

Do not force applications to organize their data around traditional relational
modeling. Organize storage and queries around how applications actually access data.

Concretely, ReduntDB does **not** require foreign keys, referential integrity,
normalization, or JOIN-heavy query plans. A `user_id` on an order is just a typed value,
not a pointer. Instead of joining at read time, applications declare **projections** —
persistent, independently indexed, automatically maintained flattened read models — and
the database keeps them in sync incrementally.

## Three defining ideas

1. **Flat records + independent indexes.** Self-contained, UUIDv7-identified records;
   indexes live in separate storage structures and are updated at commit.
2. **First-class physical projections.** Declarative, incrementally maintained read
   models with column lineage, computed aggregates, bounded JSON, and query-backed
   fields. Sources stay authoritative.
3. **Configurable consistency.** Source writes are transactional; projections can be
   updated atomically, asynchronously, or deferred — each with an explicit, inspectable
   contract and lag metadata.

## Repository layout

```
redunt-db/
├── Cargo.toml            # planned workspace (not yet created)
├── Makefile              # dev/kill/check targets (required by Phase 0 spec)
├── README.md
├── TASKS.md              # outstanding work inventory
├── .checkpoint.md        # interruption/recovery state
├── PLAN.md               # the Phase 0 specification driving this work
├── LICENSE
├── docs/
│   ├── inspirations/     # reference-system deep-dives + cross-system feature matrix
│   └── plans/            # our Phase 0 material (index: docs/plans/README.md)
│       ├── architecture/ # the ReduntDB specification (overview.md is canonical)
│       ├── decisions/    # ADR-001 .. ADR-008
│       ├── experiments/  # designs for the eight Phase 0 experiments
│       └── benchmarks/   # methodology, environment, results, conclusions
├── crates/               # (planned) modular monolith, see docs/plans/architecture/rust-architecture.md
├── examples/             # (planned)
└── benchmarks/           # (planned)
```

## Where to start reading

1. [`docs/plans/architecture/reduntdb-overview.md`](docs/plans/architecture/reduntdb-overview.md) —
   the canonical architecture summary and ADR index. Start here.
2. [`docs/inspirations/feature-analysis-matrix.md`](docs/inspirations/feature-analysis-matrix.md)
   — the piece-by-piece cross-system feature analysis (every mechanism in every reference
   system, with a ReduntDB Adopt/Adapt/Avoid/Defer verdict).
3. [`docs/inspirations/storage-engine-comparison.md`](docs/inspirations/storage-engine-comparison.md)
   — why redb is the Phase 1 substrate choice.
4. [`docs/plans/architecture/projection-engine.md`](docs/plans/architecture/projection-engine.md) —
   the defining feature of ReduntDB.
5. [`docs/plans/architecture/phase-1-roadmap.md`](docs/plans/architecture/phase-1-roadmap.md) —
   how the design becomes a real database.
6. [`TASKS.md`](TASKS.md) and [`.checkpoint.md`](.checkpoint.md) — current progress.

## Design principles

See [`docs/plans/architecture/reduntdb-overview.md`](docs/plans/architecture/reduntdb-overview.md#11-fundamental-design-principles)
for the full list. In short: flat-first storage; no mandatory FKs or JOINs; no required
normalization; UUIDv7 identities; projections as first-class objects; incremental over
recomputation; strong guarantees where promised and configurable consistency for derived
data; independent indexes; horizontal scalability by design; efficient multicore use;
Rust for safety and control.

## Development standards (Phase 0 spec)

- Rust with strict typing; avoid `unwrap()`/`expect()` in production paths; structured errors.
- Unit and integration tests; experimental limits clearly identified.
- A `Makefile` providing `make dev`, `make kill`, `make check` (plus `test`, `bench`, `clean`).
- `make dev` must invoke `make kill` first.
- No fabricated benchmark results; distinguish facts, assumptions, and recommendations.

## License

See [`LICENSE`](LICENSE).
