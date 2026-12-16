# Materialize — Research Notes

> Reference-system deep-dive for ReduntDB Phase 0. This document must stay
> consistent with the canonical decisions in
> [`docs/plans/architecture/reduntdb-overview.md`](../plans/architecture/reduntdb-overview.md)
> (ADR-001..008). Where it disagrees, the overview wins and the disagreement must be
> raised as a change request.
>
> Materialize is the **most important reference for ReduntDB's projection architecture**
> (`PLAN.md` §3.5). Read this together with ADR-006 (projection engine). The central
> question: *how does Materialize avoid recomputing an entire dataset when only a small
> part changes?*

---

## 1. What problem it solves

Materialize is a **streaming, incrementally-maintained materialized-view engine**. It turns
SQL queries into **continuously maintained materialized views** over changing data
(Kafka streams, CDC from PostgreSQL/MySQL, files). Instead of recomputing a view on every
query or every change, it keeps the view *always up to date* and answers reads from the
already-computed result.

The problem it solves: **low-latency analytical queries over continuously-updating data,
with correctness equivalent to evaluating the SQL at the read time**, without periodic
full recomputation. This is exactly the problem ReduntDB's **first-class physical
projections** face (ADR-006): derived read models that must be maintained incrementally,
with an explicit, inspectable consistency contract.

---

## 2. Fundamental data model

- **SQL surface, collection semantics underneath.** Users write PostgreSQL-compatible SQL.
  Internally, every view is a **collection**, modeled as a **multiset of
  `(data, time, diff)` triples** — the differential dataflow representation.
  - `data`: the record/value.
  - `time`: the logical timestamp at which the change occurs.
  - `diff`: an integer weight (+1 for an insertion, −1 for a retraction/update, other
    weights for aggregations/counts).
- A collection is the **integral of its updates over time**: the multiset of records is the
  running sum of all diffs up to a time. Answering a query "as of time t" means integrating
  all deltas with `time <= t`.
- Updates are never destructive: a change is expressed as a `-1` of the old state and a
  `+1` of the new state. This is what makes incremental maintenance possible — an operator
  only has to process the small delta, not the whole relation.
- SQL operators (filter, project, join, group-by/reduce, distinct) have **incremental
  formulations** over these triples, so a whole query is a dataflow of delta-consuming
  operators.

This is the conceptual anchor for ReduntDB: a projection update should be a **small delta
propagated to affected outputs**, not a recomputation.

---

## 3. Physical storage architecture

- **Dataflow engine.** Materialize is built on **Timely Dataflow** (the streaming dataflow
  runtime from the Naiad project) and **Differential Dataflow** (differential computation
  on top of timely).
- **Arrangements.** The key physical structure is the **arrangement**: an *indexed,
  retained collection*. An arrangement stores a collection sorted by a key and, per
  entry, the `(value, time, diff)` history needed to answer future deltas. Arrangements
  are how joins and reductions avoid re-scanning inputs: they keep a *shared, indexed*
  materialization that many operators reuse (including caching of repeated sub-expressions).
- **Storage/compute separation.** Modern Materialize separates the **storage layer** (which
  persists collections/arrangements, typically on object storage) from **compute
  replicas** (which run the dataflows). This lets compute be restarted or scaled without
  losing the persisted state, and lets multiple compute clusters read the same stored
  data.
- **Logical time is first-class.** Storage and compute share a **single logical timeline**;
  collections are persisted with their timestamps and associated with a **frontier**
  (the timestamp up to which progress is guaranteed).

---

## 4. Indexing architecture

- **Indexes are arrangements.** `CREATE INDEX` on a materialized view builds an
  **arrangement** keyed by the index columns. Queries that can use the index read the
  arrangement instead of scanning a collection.
- **Arrangements as join accelerators.** Join operators keep input arrangements keyed on
  the join key so that a delta on one side probes/updates only the affected keys on the
  other side — the mechanism that makes incremental joins cheap.
- **Reduction (aggregation) state.** Group-by/`reduce` operators maintain, per key,
  the aggregate state and the current output so that a change to one input record updates
  only the affected group(s), not the whole aggregate.
- **Indexes are derived, not embedded.** An index is a separate maintained structure;
  the base collection does not carry its index representation. This mirrors ADR-004
  ("indexes are independent storage structures").
- Because arrangements retain historical `diff`s up to the frontier, they support
  consistent reads at a timestamp as well as incremental maintenance.

---

## 5. Transaction guarantees

- Materialize provides **transactional reads**: a query executes at a single logical
  timestamp, so it sees a **consistent snapshot** — all inputs up to that timestamp and
  none after. There is no partial/torn view of a multi-source update.
- It aims for **strict serializability** (serializability plus real-time/linearizable
  ordering) and **read-your-writes**: the timestamp oracle hands out monotonically
  increasing timestamps so that a write acknowledged to a client is visible to that
  client's later reads.
- Historically Materialize was read-mostly (sources ingested, views maintained, and clients
  mostly read). Writable tables / write transactions arrived later; consistency for writes
  is routed through the same timestamp machinery.
- The important guarantee for ReduntDB: **a maintained view is equal to the SQL semantics
  evaluated at the read timestamp** — the maintenance is *correct by construction* against
  the incrementally-updated inputs, provided the timestamp machinery is respected.

---

## 6. Concurrency model

- **Dataflow parallelism.** Timely Dataflow runs as a set of **workers** (threads/processes).
  Dataflow state is **partitioned across workers** by key, and workers exchange data
  through a **progress-tracking** protocol within the dataflow graph.
- **Progress tracking / frontiers.** Each operator knows the frontier of its inputs — the
  earliest timestamp at which more input may still arrive. This is what lets operators
  decide when an aggregate result is *finalized* for a timestamp (and emit a retraction +
  insertion when it later changes).
- **Determinism.** Given the same inputs and timestamps, dataflow execution is
  deterministic, which makes reasoning about and testing the results tractable.
- **Backpressure.** Because operators only forward data downstream, and progress tracking
  couples producers and consumers, **backpressure propagates automatically** through the
  graph (slow downstream stages throttle upstream stages and ultimately the sources)
  rather than letting queues grow unboundedly.

---

## 7. Distribution and replication model

- **Storage / compute split.** Durable state lives in the storage layer; compute replicas
  run dataflows and read their inputs and arrangements from storage.
- **Compute clusters.** Work is organized into **compute clusters**; a cluster can have
  multiple replicas, and the cluster's dataflow state is partitioned across its workers.
- **Sources and ingest.** Sources (Kafka, CDC) are ingested durably first, then replayed
  into dataflows, so compute can be restarted and re-derive in-progress state from the
  persisted stream rather than from the upstream system.
- **Recovery by reconstitution, not recomputation.** Because inputs and arrangements are
  persisted with timestamps, a restarted or rescheduled compute replica can resume from
  storage and only re-process what it needs above its frontier — it does **not** recompute
  the whole view history from the origin.

---

## 8. Consistency model

- **One logical timeline; consistent snapshots.** Every read is at a specific timestamp,
  and the answer is the correct evaluation of the SQL at that timestamp.
- **Monotonic timestamps via a timestamp oracle**; read-your-writes; intended strict
  serializability.
- **Bounded staleness is explicit, not silent:** a client can choose `AS OF`/freshest
  timestamp semantics, and the system exposes the frontier so you can tell how fresh a
  read is. This is directly analogous to ReduntDB exposing **projection lag** rather than
  silently claiming freshness (ADR-006, `PLAN.md` §5.5).

---

## 9. Known performance bottlenecks

- **Memory / arrangement growth.** Incremental computation trades recomputation for
  *retained state*: arrangements hold indexed history, and joins/aggregations can consume
  large amounts of memory or storage for high-cardinality or high-multiplicity data.
- **Frontier / coordination latency.** Progress tracking couples workers; the pace of the
  slowest relevant input determines when results can be emitted, which can add latency.
- **Large or bursty updates.** A big source update (e.g. a huge batch or a bulk reload)
  produces a big delta that propagates through the whole graph, causing spikes and
  backpressure.
- **Join amplification.** Many-to-many joins with high degrees can blow up the number of
  `(data, time, diff)` outputs for a small input change (the classic incremental-join
  blow-up).
- **Scaling limits.** Historical designs concentrated a dataflow on a single machine;
  scaling a single very large view beyond one compute cluster is non-trivial.

---

## 10. Which concepts ReduntDB should ADOPT (and why)

- **Delta-based incremental maintenance: represent a change as a `diff` against the prior
  state.** A source-record update should propagate a small delta through a projection's
  operator graph rather than triggering full recomputation. This is the essence of ADR-006
  and `PLAN.md` §5.4 ("a source field update should not trigger an unnecessary rebuild").
- **Arrangements = retained, indexed, reusable intermediate collections.** ReduntDB's
  projection indexes and its incremental join/aggregation state should be *materialized,
  indexed, and shared*, so that repeated dependent projections reuse them. Maps to the
  "dependency registry → affected projection resolver → incremental projection planner"
  pipeline.
- **Column lineage / operator dependency graph.** Materialize's dataflow graph *is* a
  dependency graph; ReduntDB's **column lineage** (ADR-006, `PLAN.md` §5.2) is the
  declarative equivalent. The insight: maintain an explicit graph so a change touches only
  dependent outputs.
- **A single logical timeline for versions and lag.** Materialize's timestamp oracle and
  frontiers map cleanly to ReduntDB's requirement to expose **last applied source commit,
  projection version, pending changes, and lag** (`PLAN.md` §5.5) — and to
  **version-aware / snapshot-aware reads**.
- **Explicit, non-silent staleness.** Materialize never claims a view is fresher than its
  frontier; ReduntDB must "never report a projection as current when it is stale."
- **Backpressure instead of unbounded queues.** Bounded propagation from downstream to
  upstream is the correct model for ReduntDB's ASYNC/DEFERRED projection workers and its
  bounded cross-shard queues (ADR-008).
- **Recovery by reconstitution, not recomputation.** Persisted inputs + persisted
  projection state allow a crashed projection worker to resume from its last applied
  position — satisfying `PLAN.md` §5.4 "recover after process crashes."

## 11. Which concepts ReduntDB should AVOID (and why)

- **Adopting the full Timely/Differential Dataflow runtime wholesale.** It is powerful but
  a large, general, memory-hungry dependency. ReduntDB should take the *ideas* (deltas,
  arrangements, frontiers, backpressure) and implement targeted incremental operators for
  its projection field categories, not embed a general dataflow engine for Phase 0.
- **Keeping all state in memory by default.** Materialize's arrangement memory cost shows
  the danger of unbounded retained state. ReduntDB should bound projection state and lean on
  its storage engine for persistence, and it must support the DEFERRED/batched mode where
  continuous maintenance would be too expensive.
- **Always-on reactive maintenance for every projection.** ReduntDB needs ATOMIC / ASYNC /
  DEFERRED (ADR-006); forcing synchronous, continuously-reactive maintenance everywhere
  would destroy write throughput (explicitly warned against in `PLAN.md` §6.2).
- **A hard global serialization point for ordinary writes.** Materialize's single timeline
  is appropriate for its streaming model but ReduntDB's source writes must stay local and
  fast (ADR-005, ADR-007); global coordination must not be on the ordinary write path.
- **Many-to-many incremental joins without guards.** The incremental-join blow-up must be
  avoided by design — e.g. ReduntDB's **query-backed fields** (`QUERY MIMIC`) deliberately
  keep large child collections *out* of the projection instead of maintaining an explosive
  join (`PLAN.md` §5.3D).

---

## Implications for ReduntDB

Materialize is the canonical reference for **ADR-006 (projection engine)**:

- **ADR-006:** adopt delta-based incremental maintenance and a dependency/lineage graph;
  implement per-field-type incremental operators (materialized source fields = simple
  deltas; computed fields = incremental aggregates à la `reduce`; bounded JSON = bounded
  state; query-backed fields = on-demand, not maintained). Expose a single logical
  timeline so **lag/version metadata** is meaningful.
- **ADR-008 (Concurrency):** adopt backpressure and bounded queues; a projection worker is
  an example of asynchronous work confined to the "async for coordination/IO" boundary,
  never an async task per storage op.
- **ADR-005 (Transactions):** keep source writes local and transactional; projection
  maintenance for ASYNC/DEFERRED runs off the commit log, not inside the write path.
- **ADR-001 (Storage):** projections and source records share the same storage primitives;
  arrangements map to "independently indexed, persisted read models."
- **`PLAN.md` §5.3D / §5.4:** the query-backed-field design (`QUERY MIMIC`) is ReduntDB's
  deliberate answer to Materialize's join-amplification risk — compute large collections on
  demand instead of maintaining them.

---

## References

- Materialize documentation — https://materialize.com/docs/
- McSherry, Murray, Isaacs, Isard, *Differential Dataflow*, CIDR 2013 —
  https://www.cidrdb.org/cidr2013/Papers/CIDR13_Paper111.pdf
- Murray, McSherry, Isaacs, Isard, *Naiad: A Timely Dataflow System*, SOSP 2013 —
  https://dl.acm.org/doi/10.1145/2517349.2522738
- Differential Dataflow project — https://github.com/timelydataflow/differential-dataflow
- *Differential Dataflow* (book/documentation by Frank McSherry) —
  https://timelydataflow.github.io/differential-dataflow/
- Gupta & Mumick, *Maintenance of Materialized Views: Problems, Techniques, and
  Applications*, IEEE Data Eng. Bull. 1995 —
  https://www.cs.umd.edu/~nick/p/Fast_Enough/mumick.pdf
