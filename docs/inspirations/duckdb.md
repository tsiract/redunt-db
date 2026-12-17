# DuckDB — Research Note

> Scope: deep-dive requested by `PLAN.md` §3.8 and required to remain consistent with
> `docs/plans/architecture/reduntdb-overview.md` (ADR-001..008). DuckDB is the reference here for
> **columnar, vectorized, in-process analytics**; it is *not* an OLTP substrate. The point of
> this note is what ReduntDB — a row/record-oriented transactional system — can learn from
> **vectorized analytical execution, compression, and zone maps** for its physical projections
> (ADR-006) and analytical reads, not to adopt DuckDB as an engine.

DuckDB is an **in-process (embedded), columnar, vectorized OLAP database**. It runs inside the
host application's process like SQLite, but is designed for analytical (aggregation/scan-heavy)
workloads rather than transactional row-by-row OLTP: data is stored **by column**, execution is
**vectorized**, and parallelism is **morsel-driven** across cores. It provides ACID transactions
with a **single-writer** model, and it deliberately does not distribute.

## 1. What problem it solves

DuckDB solves the problem of **fast analytical SQL without a server and without moving data
out of the process**. Where a client/server warehouse needs a network hop, deployment, and a
separate data-load step, DuckDB is a library that queries in-process data (native tables and
external files such as Parquet) at near-native speed. Its engineering focus:

- Make **aggregation/scan-heavy** queries fast via columnar storage and vectorized execution.
- Be **zero-configuration and embedded** — link it in, no daemon, no separate process.
- Exploit **all available cores** on a single machine for a single query.
- Handle data that lives in files or the host program's memory, not just in its own files.

It explicitly does **not** target high-concurrency transactional throughput or distribution.

## 2. Fundamental data model

- **Logical model: relational** (tables, SQL, typed columns, nested types such as lists/structs).
- **Physical model: columnar.** A table is stored as **columnar segments**, grouped into **row
  groups** (horizontal partitions of rows). Each **column** within a row group is stored in a
  contiguous, compressed segment. Scanning a few columns reads only those columns' segments —
  the columnar bet.
- Because reads touch whole column vectors, the natural unit of processing is a **vector** (a
  batch of values), not a single row.
- Nested/struct/list types are folded into the same columnar block layout so analytical queries
  over semi-structured data still read column-wise where possible.

## 3. Physical storage architecture

```
  row group ──────────────────────────────────────────────►
  ┌────────────┬────────────┬────────────┬────────────┐
  │  col A seg │  col B seg │  col C seg │  col D seg │   (per-column, compressed,
  └────────────┴────────────┴────────────┴────────────┘    with min/max zone maps)
      │
      └─ compression: dictionary / RLE / bit-packing / frame-of-reference / FSST(strings)
```

- **Columnar storage + compression.** Each column segment is compressed with a codec chosen per
  segment (dictionary, run-length, bit-packing, frame-of-reference, and FSST for strings).
  Compression both shrinks storage and speeds scans (less I/O, CPU-friendly encodings).
- **Buffer manager / on-disk mode.** DuckDB can run fully in memory and also persist to a
  single-file database; a buffer manager spills/reads **columnar blocks** through a block-based
  file format.
- **Row groups as the pruning unit** — min/max statistics per column per row group enable
  skipping (zone maps, §4).
- **Append-oriented writes.** New data is appended; bulk ingestion is the happy path (the
  **Appender** API appends without per-row SQL overhead). In-place updates/deletes are the
  exception and are handled via versioning + later compaction.

## 4. Indexing architecture

- **Zone maps (min/max per column per segment) are the primary pruning mechanism.** During a
  scan, a filter predicate is checked against each segment's min/max; segments that cannot
  contain matching values are **skipped**. This is a statistical "index" maintained
  automatically with the data and requires no separate structure.
- **ART indexes (Adaptive Radix Tree).** DuckDB provides **ART** indexes for point/range lookups
  and for enforcing constraints (e.g. primary key/uniqueness). An ART is a compressed radix tree
  giving efficient equality lookups and prefix-ordered search over keys.
- **Indexes are optional and secondary to scans.** For typical analytical workloads, scanning +
  zone-map pruning + vectorized filtering beats index lookups; indexes matter for selective
  point lookups and constraints.
- There is **no general B-tree/ordered secondary index** in the classic OLTP sense, and no
  planner that must choose among many index types — the model is "scan fast, prune smart".

## 5. Transaction guarantees

- **ACID with MVCC** — both for the in-memory representation and for the on-disk (persistent)
  database. Readers see a consistent snapshot while a writer proceeds.
- **Snapshot isolation**, with an **optimistic** conflict model: a transaction that cannot commit
  (e.g. a concurrent write conflict) fails and is retried by the caller.
- **Single-writer semantics.** Only **one write transaction** may be active/modifying the
  database at a time; multiple readers are concurrent. This is the key limitation versus an OLTP
  engine and is a deliberate scope choice.
- **Bulk-append ingestion** is the fast, well-supported write path; high-frequency small OLTP
  updates are *not* DuckDB's target.

## 6. Concurrency model

- **Vectorized execution.** Operators process **vectors** (batches of values, ~2048 wide, the
  engine's `STANDARD_VECTOR_SIZE`) instead of one tuple per call. This amortises per-row
  interpreter overhead, improves branch prediction and cache use, and lets tight loops run over
  contiguous arrays.
- **Morsel-driven parallelism.** A scan splits work into small **morsels** (bounded chunks of
  rows) distributed to a pool of worker threads by a task scheduler; each worker runs the
  operator pipeline over its morsel. This load-balances work across cores dynamically and keeps
  parallelism data-driven rather than partition-driven.
- **Pull-based pipelines.** Execution is a pipeline of operators pulling vectors from sources;
  blocking operators (aggregation, sort, join build) sit at pipeline breakers.
- **Single writer.** Writes are serialised (see §5) while reads scale across threads.

## 7. Distribution and replication model

- **None — and that is a deliberate design decision.** DuckDB is a single-node, in-process
  library: no sharding, no replication, no consensus. "Scaling out" is left to the host (e.g.
  reading from a shared object store, or running many processes over separate data).
- It can read **external columnar files** (Parquet and others) directly and query them, which is
  how data distributed across files/object storage is handled — by reading files, not by
  distributing the engine.

## 8. Consistency model

- **ACID, snapshot-isolated** transactions on a single node; readers get a consistent snapshot.
- **Single writer** means no cross-writer conflicts to reconcile: consistency is straightforward
  because the write side is serialised.
- No eventual/bounded-staleness model exists because there is no distribution.

## 9. Known performance bottlenecks

- **Write path / updates.** Single-writer plus append-oriented storage makes high-concurrency
  OLTP writes and many small in-place updates a poor fit; updates/deletes create versioned rows
  that must be compacted, and they lag the append path.
- **Compaction / vacuum of versions.** Versioned (MVCC) rows and deletes need cleanup; heavy
  delete/update workloads accumulate garbage until compaction.
- **Memory headroom.** Analytical operators (large joins, sorts, aggregations) can exceed memory;
  the buffer manager spills, but spill performance and memory sizing are operational concerns.
- **Zone-map granularity.** Pruning is only as good as the min/max statistics; poorly correlated
  or skewed data limits skipping, and zone maps do not help equality on high-cardinality keys by
  themselves.
- **ART index scaling.** ART indexes speed point lookups but are not a blueprint for large
  ordered scans or multi-column covering access; index maintenance on bulk loads is a cost.
- **Not built for concurrency scaling.** A single query uses many cores well, but many concurrent
  *writers* do not scale (single writer).

## Feature-by-feature analysis

| Mechanism | Verdict | One-line justification |
|-----------|---------|------------------------|
| In-process columnar OLAP | **Adapt** | Adopt columnar *representation* for analytic projections (ADR-006) while keeping source records row/record-oriented. |
| Vectorized execution (vectors ~2048) | **Adapt** | Excellent for analytic projection scans/aggregations; apply to projection reads, not to the OLTP record write path. |
| Morsel-driven parallelism | **Adapt** | Dynamic, data-driven work-splitting is a strong template for multicore scan/aggregate work (ADR-008), within a shard. |
| Compression (dictionary/RLE/bit-pack/FSST) | **Adopt** | Compress projection column segments to cut storage and I/O; encoding is a physical choice above the record model. |
| Zone maps (min/max pruning) | **Adopt** | Cheap, automatically-maintained range pruning that complements ADR-004 ordered indexes for scan-heavy projection queries. |
| ART indexes | **Adapt** | Useful for point-lookup/constraint cases, but ReduntDB's ordered indexes (B-tree/`OrderedIndex`) remain primary (ADR-004). |
| MVCC (in-memory + on-disk) | **Adopt** | Confirms MVCC snapshot isolation layered above storage (ADR-005); validates versioned storage + snapshot reads. |
| Bulk-append ingestion | **Adopt** | A dedicated high-throughput append path echoes ADR-003/005's append-like writes and enables fast projection backfill. |
| Single-writer model | **Avoid** (as global model) | One writer for the whole DB would serialize all sources; ReduntDB runs **one writer per shard** across many shards (ADR-008). |
| Embedded / in-process design (no server) | **Adopt** | Matches ReduntDB's modular-monolith stance (ADR-008): no mandatory network hop between query and storage. |

## Implications for ReduntDB

- **ADR-001 (storage engine):** DuckDB is **not** a candidate substrate — it is an OLAP engine
  with a single-writer, append-oriented, columnar model unsuited to ReduntDB's transactional
  record workload. Its ideas (compression, zone maps, vectorized scans) are takeaways for the
  *projection* layer, not the record substrate.
- **ADR-003 (record format):** Columnar/vectorized representation is a **physical projection
  concern**, not the record encoding; source records stay compact binary and row/record-oriented.
- **ADR-004 (indexing):** Keep ordered B-tree/`OrderedIndex` as the primary index (DuckDB shows
  ART for point lookups, but ordered indexes are ReduntDB's contract); adopt **zone maps** as a
  complementary scan-pruning aid for projection data.
- **ADR-005 (transactions):** DuckDB's MVCC snapshot model corroborates ADR-005; its
  **bulk-append** path corroborates the append-friendly write model. Adopt the *append* idea,
  avoid the *single global writer*.
- **ADR-006 (projections):** The main payoff: store analytic projection columns **columnar +
  compressed**, prune with **zone maps**, and evaluate projection scans **vectorized**. This is
  the "columnar read representation vs. write model" idea from
  `docs/inspirations/storage-engine-comparison.md` §6, realized inside ReduntDB.
- **ADR-008 (concurrency model):** Adopt **morsel-driven, data-driven parallel scans** for
  analytic work *within a shard*, while keeping ReduntDB's shard-per-core writers (not DuckDB's
  single whole-database writer).
- **Scope reminder:** ReduntDB is row/record-oriented for OLTP; DuckDB contributes techniques
  for **analytical projection reads**, not a replacement for the transactional core.

## References

- Raasveldt, M., Muehleisen, H. *DuckDB: an Embeddable Analytical Database.* SIGMOD 2019.
  https://dl.acm.org/doi/10.1145/3299869.3320212
- DuckDB documentation (architecture, vectorized execution, storage, indexes, MVCC,
  `STANDARD_VECTOR_SIZE`, Appender, ART indexes). https://duckdb.org/docs/
- DuckDB source repository. https://github.com/duckdb/duckdb
- Neumann, T. *Efficiently Compiling Efficient Query Plans for Modern Hardware.* VLDB 2011.
  https://www.vldb.org/pvldb/vol4/p539-neumann.pdf
- Leis, V. et al. *Morsel-Driven Parallelism: A NUMA-Aware Query Evaluation Framework for the
  Many-Core Age.* SIGMOD 2014. https://dl.acm.org/doi/10.1145/2588555.2610507
- Leis, V. et al. *The Adaptive Radix Tree: ARTful Indexing for Main-Memory Databases.* ICDE 2013.
  https://db.in.tum.de/~leis/papers/ART.pdf
- Abadi, D. et al. *The Design and Implementation of Modern Column-Oriented Database Systems.*
  Foundations and Trends in Databases, 2013.
- Berenson, H. et al. *A Critique of ANSI SQL Isolation Levels.* SIGMOD 1995.
  https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/tr-95-51.pdf
- ReduntDB `docs/inspirations/storage-engine-comparison.md` §6, `docs/inspirations/tikv.md` (SQL-over-KV),
  `docs/plans/architecture/reduntdb-overview.md`.
