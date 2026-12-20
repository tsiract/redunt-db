ReduntDB - Phase 0: Architecture Research, Technical Feasibility, and Performance Validation

1. Role and Mission

Act as a Principal Database Architect, Distributed Systems Engineer, Storage Engine Engineer, Rust Systems Programmer, and Database Performance Researcher.

Your mission is to conduct Phase 0 of ReduntDB, an experimental database system designed around a fundamentally different approach to data modeling, storage, querying, indexing, transactions, and horizontal scaling.

This is NOT a request to immediately build a production-ready database.

Phase 0 is an intensive research, architecture, experimentation, and technical validation phase.

You must:

1. Research existing database architectures and implementations.
2. Study their internal storage engines, transaction mechanisms, indexing strategies, concurrency models, and distributed architectures.
3. Identify which concepts should be adopted, adapted, or avoided.
4. Develop a coherent architecture for ReduntDB.
5. Build small but meaningful Rust prototypes to validate critical concepts.
6. Benchmark the prototypes against relevant existing technologies where practical.
7. Document findings, architectural decisions, trade-offs, and performance results.
8. Produce a technical roadmap for the next development phase.

Do not blindly invent new mechanisms when mature, proven approaches already exist.

Do not blindly copy existing database architectures either.

The objective is to identify a practical architecture that combines the strongest ideas from existing systems while establishing ReduntDB’s own identity.

⸻

2. What Is ReduntDB?

ReduntDB is a Rust-based database designed for:

* High performance.
* Horizontal scalability.
* Flat-first data storage.
* Denormalized read models.
* First-class physical projections.
* Sophisticated indexing.
* Transactional writes.
* Configurable consistency.
* Incremental data synchronization.
* Efficient concurrent execution.
* Distributed storage and replication.
* Developer-friendly data access.

The fundamental design principle is:

Do not force applications to organize their data around traditional relational modeling. Organize storage and queries around how applications actually access data.

ReduntDB should not depend on conventional relational database requirements such as foreign keys, enforced referential integrity, mandatory normalization, or expensive JOIN operations.

However, this does not mean sacrificing transactions, durability, correctness, or predictable query behavior.

We still want transactional data operations, but we want the ability to control consistency boundaries and tolerate temporarily stale derived data where appropriate.

The database should be designed around independent records, typed fields, JSON-compatible data, indexes, and automatically maintained projections.

2.1 Fundamental design principles

1. Flat-first storage instead of relational-first storage.
2. No mandatory foreign keys.
3. No mandatory JOIN operations.
4. No requirement to normalize data.
5. No globally sequential integer primary keys.
6. Independent records with globally unique identifiers.
7. Physical projections as first-class database objects.
8. Incremental synchronization instead of unnecessary full recomputation.
9. Strong transactional guarantees where explicitly supported.
10. Configurable consistency for derived data.
11. Sophisticated indexes independent of physical record storage.
12. Horizontal scalability from the architectural foundation.
13. Efficient use of modern multicore hardware.
14. Rust for memory safety, predictable performance, and low-level control.
15. Avoid unnecessary abstraction, allocations, copying, and synchronization overhead.

Do not interpret these principles as prohibiting relational capabilities entirely. SQL-like querying, filtering, sorting, aggregation, and transactional operations can still exist.

The distinction is that relational normalization and referential constraints are not the foundation of the system.

⸻

3. Research Existing Database Systems

This is one of the most important parts of Phase 0.

Research existing systems deeply enough to understand their internal architecture, not merely their marketing features.

Prioritize the following systems.

3.1 MongoDB

Study:

* BSON and document representation.
* ObjectId generation.
* WiredTiger storage architecture.
* Document-level concurrency.
* MVCC and transaction implementation.
* Write-ahead logging.
* B-tree indexes.
* Compound indexes.
* Multikey indexes.
* Partial indexes.
* TTL indexes.
* Wildcard indexes.
* Text and geospatial indexing.
* Replica sets.
* Sharding architecture.
* Shard key selection.
* Chunk balancing.
* Change streams.
* Aggregation pipelines.
* Materialized views and their limitations.
* Query planning and execution.

Determine which MongoDB ideas ReduntDB should adopt and which limitations our architecture should avoid.

3.2 PostgreSQL

Study:

* Heap storage.
* Tuple representation.
* MVCC.
* WAL.
* Checkpointing.
* Vacuum and garbage collection.
* B-tree indexing.
* Hash indexing.
* GIN and GiST.
* BRIN.
* Partial and expression indexes.
* JSONB.
* Query planning.
* Buffer management.
* Parallel execution.
* Transaction isolation.
* Lock management.
* Logical replication.
* Physical replication.
* Partitioning.

Pay particular attention to how PostgreSQL separates storage, indexes, transactions, and query execution.

Identify mechanisms that could be adapted without adopting relational constraints as the foundation of ReduntDB.

3.3 YugabyteDB

Study:

* DocDB.
* RocksDB integration.
* Distributed SQL architecture.
* Tablet-based partitioning.
* Raft replication.
* Distributed transactions.
* MVCC.
* Distributed query execution.
* Index distribution.
* Automatic rebalancing.
* Node failures and recovery.
* Cross-partition transactions.

Understand how a distributed database can provide transactional behavior without requiring every operation to execute on a single machine.

3.4 CockroachDB

Study:

* Range-based partitioning.
* Raft groups.
* Transaction coordinator.
* MVCC.
* Distributed transactions.
* Serializable isolation.
* Replication.
* Leaseholders.
* Range rebalancing.
* Distributed SQL execution.
* Secondary indexes.
* Hotspot mitigation.

Pay particular attention to transaction coordination and distributed consistency costs.

3.5 Materialize

This is an especially important reference for ReduntDB’s projection architecture.

Study:

* Incremental view maintenance.
* Differential dataflow.
* Dependency tracking.
* Materialized view maintenance.
* Dataflow execution.
* Incremental aggregation.
* Update propagation.
* Backpressure.
* Fault recovery.
* Consistency semantics.

Understand how Materialize avoids recomputing entire datasets when only a small part changes.

Determine which mechanisms could be applied to physical projections in ReduntDB.

3.6 ScyllaDB

Study:

* Shard-per-core architecture.
* Shared-nothing execution.
* CPU affinity.
* Memory ownership.
* Per-shard caches.
* Memtables.
* SSTables.
* Compaction.
* Token ranges.
* Distributed replication.
* Asynchronous execution.
* Network handling.

This is an important reference for designing a high-performance Rust database that efficiently uses available CPU cores.

3.7 FoundationDB

Study:

* Ordered key-value storage.
* Transaction model.
* Transaction isolation.
* Conflict detection.
* MVCC.
* Commit protocol.
* Storage servers.
* Transaction servers.
* Log systems.
* Distributed coordination.

Understand how a transactional key-value foundation can support higher-level database abstractions.

3.8 Additional systems

Also investigate:

* TiKV.
* TiDB.
* RocksDB.
* Apache Cassandra.
* Redis.
* SurrealDB.
* FerretDB.
* DuckDB.
* SingleStore.
* Apache Pinot.
* ClickHouse.

Do not spend equal time on every system. Prioritize those with architectural relevance.

For each system, document:

1. What problem it solves.
2. Its fundamental data model.
3. Its physical storage architecture.
4. Its indexing architecture.
5. Its transaction guarantees.
6. Its concurrency model.
7. Its distribution and replication model.
8. Its consistency model.
9. Its known performance bottlenecks.
10. Which concepts ReduntDB should adopt.
11. Which concepts ReduntDB should avoid.

Use official documentation, technical papers, source code, engineering articles, and benchmarks.

Prioritize primary sources over marketing material.

Record source URLs and publication dates where available.

⸻

4. ReduntDB Data Model

ReduntDB should not be designed around conventional relational tables and foreign key relationships.

Instead, investigate a flat record-oriented storage model.

A record should have:

* Globally unique ID.
* Schema version.
* Record version.
* Commit timestamp or equivalent version metadata.
* Typed fields.
* Optional JSON data.
* Optional metadata.
* Index references managed independently from the record.

Example logical model:

CREATE TABLE users (
    id UUID PRIMARY KEY,
    name VARCHAR(150),
    email VARCHAR(255),
    metadata JSON
);
CREATE TABLE orders (
    id UUID PRIMARY KEY,
    user_id UUID,
    status VARCHAR(30),
    total DECIMAL(12,2),
    metadata JSON
);

The user_id field is simply a typed value.

It does not automatically create a foreign key, enforce referential integrity, or require a JOIN.

The application can use the identifier to associate records.

ReduntDB should not automatically reject an order because its referenced user does not exist.

It should allow applications to decide how to handle missing references.

4.1 IDs

Investigate:

* UUIDv7.
* MongoDB ObjectId.
* ULID.
* Snowflake-style IDs.
* Other distributed ID generation mechanisms.

Preferred starting point: UUIDv7.

Requirements:

* Globally unique without a central allocator.
* Suitable for distributed generation.
* Efficient index representation.
* Time-sortable where useful.
* Independent of physical partition location.
* Stable when records migrate between nodes.

Do not use monotonically increasing integer primary keys as the default.

Benchmark UUIDv7 against ObjectId-like identifiers for:

* Storage overhead.
* Index size.
* Insert throughput.
* Random versus ordered insertion.
* Cache locality.
* Distributed partition behavior.

Do not assume the preferred ID is automatically the fastest option.

⸻

5. First-Class Physical Projections

This is one of ReduntDB’s defining features.

Projections are not ordinary virtual views.

They are physical, persistent, independently indexed, automatically maintained read models.

A projection combines selected fields from multiple source records or source tables into a flattened physical structure.

The original source records remain authoritative.

The projection stores copied, derived, or aggregated values for efficient reads.

5.1 Example

Source data:

CREATE TABLE users (
    id UUID PRIMARY KEY,
    name VARCHAR(150),
    email VARCHAR(255)
);
CREATE TABLE orders (
    id UUID PRIMARY KEY,
    user_id UUID,
    status VARCHAR(30),
    total DECIMAL(12,2)
);
CREATE TABLE order_items (
    id UUID PRIMARY KEY,
    order_id UUID,
    product_name VARCHAR(150),
    quantity INTEGER,
    price DECIMAL(12,2)
);

Create a projection:

CREATE PROJECTION order_flat (
    order_id UUID PRIMARY KEY,
    customer_name VARCHAR(150)
        REFERENCES users.name
        VIA orders.user_id = users.id,
    customer_email VARCHAR(255)
        REFERENCES users.email
        VIA orders.user_id = users.id,
    status VARCHAR(30)
        REFERENCES orders.status,
    total DECIMAL(12,2)
        REFERENCES orders.total
);

Here, REFERENCES means source-field mapping and materialization.

It does NOT mean a foreign key or a pointer to another record.

The projection physically stores the copied values.

An application querying order_flat should not need to perform the original joins.

5.2 Column lineage

Every projection field should have a defined origin.

For example:

users.name
    |
    +----> order_flat.customer_name
    |
    +----> customer_order_flat.customer_name
    |
    +----> user_activity_flat.user_name

These are physically separate values but logically originate from one authoritative source.

The catalog should understand:

* Source table.
* Source column.
* Projection.
* Destination column.
* Dependency relationship.
* Transformation definition.
* Schema version.
* Synchronization state.

If users.name changes, the database knows which projections are affected.

The system should not require developers to manually maintain every duplicated value.

5.3 Projection field types

Research and design the following field categories.

A. Materialized source fields

customer_name VARCHAR(150)
    REFERENCES users.name

The source value is copied into the projection.

B. Computed fields

item_count BIGINT
    COMPUTED COUNT(order_items.id)

Other examples:

subtotal DECIMAL(12,2)
    COMPUTED SUM(order_items.quantity * order_items.price)

Investigate efficient incremental aggregation.

Do not recompute entire collections for every small update.

C. Bounded JSON fields

metadata JSON(16KB)

Define the size limit in bytes.

For bounded arrays, consider explicit maximum element counts and byte limits.

Do not embed arbitrarily large collections.

D. Query-backed fields

Large collections should not automatically be embedded into the parent projection.

Example:

all_items QUERY MIMIC FROM order_items
    WHERE order_items.order_id = order_flat.order_id

This should store a compiled query definition in catalog metadata, not millions of records or an array of record pointers.

The query should execute only when explicitly requested.

It should support:

* Filters.
* Sorting.
* Index selection.
* Pagination.
* Keyset cursors.
* Limits.
* Snapshot-aware reads.
* Resource limits.
* Query timeouts.

Example:

SELECT *
FROM order_flat
WHERE order_id = '...';
SELECT *
FROM order_flat.all_items
LIMIT 100;

The second query should resolve to an indexed source-table query.

For example, an index on:

CREATE INDEX idx_order_items_order_id_id
ON order_items(order_id, id);

should support efficient retrieval of an order’s items.

Do not assume that an index makes returning one million records inexpensive.

The query must remain paginated.

Investigate whether query-backed fields should be implemented as a dedicated query API instead of pretending they are ordinary columns.

5.4 Projection maintenance

Research and design a reliable incremental maintenance engine.

Expected behavior:

Source record update
        |
        v
Transactional WAL / commit log
        |
        v
Change event
        |
        v
Dependency registry
        |
        v
Affected projection resolver
        |
        v
Incremental projection planner
        |
        v
Projection update
        |
        v
Projection indexes updated

Requirements:

* Detect affected source fields.
* Identify dependent projections.
* Identify affected projection records.
* Update only affected logical fields.
* Avoid unnecessary recomputation.
* Support incremental aggregates.
* Handle deletes and tombstones.
* Handle updates occurring during backfill.
* Recover after process crashes.
* Support retries and idempotency.
* Prevent lost updates.
* Handle high-fan-out changes.
* Support projection rebuilds.
* Monitor synchronization lag.

A source field update should not trigger an unnecessary rebuild of an entire projection or collection.

Important distinction: an LSM-based storage engine may physically write a new record version even when only one logical field changed. Avoiding unnecessary computation and index maintenance is the goal, not pretending physical storage can always update bytes in place.

5.5 Projection synchronization modes

Investigate configurable synchronization modes.

Possible starting model:

SYNC ATOMIC
SYNC ASYNC
SYNC DEFERRED

These are conceptual names, not final syntax.

Atomic

Source update and projection update participate in the same supported transaction boundary.

Async

Source update commits first, and a durable background worker updates projections.

Temporary projection lag is allowed.

Deferred

Updates are accumulated and processed according to a defined schedule, batch, or explicit maintenance operation.

All modes must have documented guarantees.

The database must never silently claim that a projection is current when it is stale.

Provide metadata such as:

* Last applied source commit.
* Projection version.
* Last successful synchronization.
* Pending changes.
* Synchronization lag.
* Failed update count.

Investigate how to provide read-your-writes behavior when an application requires it.

⸻

6. Transactional Model Without Mandatory Relational Constraints

ReduntDB must not become a database that sacrifices correctness for speed.

We want transactional behavior without forcing traditional relational modeling.

Study:

* MVCC.
* WAL.
* Optimistic concurrency control.
* Snapshot isolation.
* Serializable transactions.
* Conflict detection.
* Atomic batches.
* Write ordering.
* Commit coordination.
* Recovery.
* Distributed transaction protocols.

6.1 Source records

Source records are authoritative.

A successful transaction must have clearly defined durability and atomicity guarantees.

Investigate transaction scopes:

1. Single-record transaction.
2. Multiple records within one partition.
3. Multiple partitions on the same node.
4. Multiple nodes.
5. Cross-shard distributed transaction.

Do not assume all transaction scopes have equal performance or guarantees.

Define the costs and trade-offs of each.

6.2 Projection consistency

Projection synchronization may be asynchronous.

This means source data can be committed while a derived projection is temporarily behind.

This is acceptable if the consistency contract is explicit.

For example:

Source transaction:
    COMMITTED
Projection:
    PENDING
Projection:
    UPDATED

The database must provide mechanisms to inspect projection freshness.

Investigate:

* Strong consistency.
* Eventual consistency.
* Read-your-writes.
* Snapshot consistency.
* Bounded staleness.
* Version-aware reads.

Do not enforce strong synchronization for every projection if that destroys write throughput.

However, do not allow silent data loss or corrupted projection state.

Distinguish between:

* A source transaction that was not committed.
* A source transaction that was committed.
* A projection update that is pending.
* A projection update that failed and requires recovery.

6.3 Avoid unnecessary distributed coordination

Prefer local transactions when records are colocated.

Investigate strategies for placing related records and projections within the same partition.

Cross-partition operations should be explicit and measured.

Do not introduce global locks or global coordination into ordinary writes.

⸻

7. Sophisticated Indexing Architecture

Indexing must be treated as a first-class subsystem.

Do not simply implement one generic index and assume it will support all workloads.

Research and propose a modular index architecture.

Investigate:

1. B-tree.
2. B+ tree.
3. LSM-based indexes.
4. Hash indexes.
5. Composite indexes.
6. Unique indexes.
7. Partial indexes.
8. Covering indexes.
9. Range indexes.
10. Prefix indexes.
11. JSON path indexes.
12. Inverted indexes.
13. Full-text indexes.
14. Bitmap indexes.
15. Geospatial indexes.
16. Bloom filters.
17. Learned indexes where appropriate.

Not every index needs to be implemented during Phase 0.

Prioritize practical indexes.

7.1 Independent indexes

Indexes must be independent storage structures.

A record should not contain its entire index representation.

Example:

CREATE INDEX idx_orders_status
ON orders(status);
CREATE INDEX idx_orders_user_status
ON orders(user_id, status);
CREATE INDEX idx_order_items_order_id_id
ON order_items(order_id, id);

Projection indexes should also be independently defined:

CREATE INDEX idx_order_flat_customer_status
ON order_flat(customer_email, status);

The query planner must select appropriate indexes.

7.2 Query optimization

Research:

* Cost-based optimization.
* Cardinality estimation.
* Selectivity.
* Statistics collection.
* Index intersection.
* Composite index selection.
* Predicate pushdown.
* Projection pruning.
* Filter execution.
* Sorting optimization.
* Pagination.
* Query plan caching.

Investigate how to make query execution efficient without depending on traditional JOIN-heavy query plans.

The planner should understand projection lineage and query-backed fields.

7.3 Index maintenance

Measure the write overhead of indexes.

An index that makes reads faster but destroys write throughput may not be worthwhile.

Investigate:

* Incremental index updates.
* Batched writes.
* Write amplification.
* Index compaction.
* Index rebuilds.
* Index recovery.
* Concurrent index creation.
* Online index changes.

⸻

8. Horizontal Scaling and Distributed Architecture

Horizontal scalability must be considered from the beginning.

Do not design the database as a single-node engine and assume that adding replication later will be easy.

Research the architectures of YugabyteDB, CockroachDB, TiKV, ScyllaDB, MongoDB, and FoundationDB.

8.1 Separate identity, routing, and physical location

These must be separate concepts:

Record ID
    |
    +----> Globally unique record identity
Partition Key
    |
    +----> Logical partition assignment
Partition Map
    |
    +----> Physical node assignment
Physical Location
    |
    +----> Disk, shard, replica

Moving a record between nodes must not change its ID.

8.2 Virtual partitions

Investigate virtual partitioning.

Example:

Virtual Partitions: 4096
Node A:
    VP 0-511
Node B:
    VP 512-1023
Node C:
    VP 1024-1535
Node D:
    VP 1536-2047
...

This is illustrative, not a fixed requirement.

The partition map should be independent of the number of physical nodes.

Avoid simple hash(key) % node_count routing because adding or removing a node can remap a large portion of the dataset.

Investigate stable hashing, partition maps, consistent hashing, and epoch-based routing.

8.3 Partition strategies

Support research into:

* Hash partitioning.
* Range partitioning.
* Composite partitioning.
* Tenant-aware partitioning.
* Time-based partitioning.
* Bucketed partitioning.

Do not force every database to partition by tenant ID.

A very large tenant can become a hotspot.

Investigate strategies for splitting large tenants across multiple partitions.

8.4 Colocation

Related records should be colocated where practical.

Example:

orders
order_items
order_flat

If they use the same logical partition key, the system can reduce cross-partition operations.

However, avoid creating oversized partitions.

A single order with millions of items must not force every item into one unbounded physical hotspot.

Investigate bucketing strategies.

8.5 Replication

Research Raft-based replication.

Consider:

* Per-partition Raft groups.
* Replication factor 3.
* Leader-based writes.
* Quorum acknowledgments.
* WAL replication.
* Follower reads.
* Snapshot transfer.
* Failure detection.
* Leader election.
* Replica recovery.
* Topology-aware placement.

Do not implement a single global consensus group for the entire database.

Investigate the control plane separately from the data plane.

Control plane

Responsible for:

* Cluster metadata.
* Node membership.
* Partition ownership.
* Replica placement.
* Schema metadata.
* Projection definitions.
* Rebalancing.
* Topology epochs.

Data plane

Responsible for:

* Record reads and writes.
* Local transactions.
* WAL.
* MVCC.
* Indexes.
* Storage.
* Query execution.
* Replication traffic.

8.6 Rebalancing

Investigate a safe partition migration process:

Node joins
    |
    v
Register node
    |
    v
Calculate placement
    |
    v
Select partitions
    |
    v
Snapshot transfer
    |
    v
Replicate concurrent changes
    |
    v
Verify data
    |
    v
Update ownership epoch
    |
    v
Activate new owner
    |
    v
Retire old owner

Consider fencing tokens and ownership epochs to prevent split-brain behavior.

⸻

9. Storage Engine Architecture

Investigate whether ReduntDB should initially build on an existing storage engine or implement its own.

Evaluate:

* RocksDB.
* redb.
* Fjall.
* sled.
* Custom LSM tree.
* Custom B-tree.
* Other mature Rust-compatible storage engines.

Do not automatically choose the most familiar option.

Compare:

* Read throughput.
* Write throughput.
* Random reads.
* Sequential writes.
* Range scans.
* Compaction.
* Write amplification.
* Memory consumption.
* Crash recovery.
* Snapshot support.
* Iterator performance.
* Transaction support.
* Operational complexity.
* License and maintenance status.

9.1 Logical versus physical records

Separate logical schema from physical storage encoding.

A logical record might be:

{
  "id": "019...",
  "name": "Example",
  "email": "example@example.com",
  "metadata": {
    "region": "APAC"
  }
}

Do not assume storing every record as JSON is the optimal physical representation.

Investigate compact binary record encoding.

Consider:

* Fixed-width fields.
* Variable-length fields.
* Column IDs.
* Schema versions.
* Null bitmaps.
* Variable-length offsets.
* Large-value overflow storage.
* Compression.
* Checksums.
* Record version metadata.

A possible logical physical header:

Record Header
    table_id
    record_id
    schema_version
    record_version
    commit_timestamp
    flags
Field Data
    field_id
    field_type
    field_length
    field_value

This is a conceptual format, not a final specification.

The storage engine should not need to know whether a record belongs to an ordinary table or a projection.

Both should use the same fundamental storage primitives.

⸻

10. Rust Architecture

Rust is the required implementation language.

Phase 0 must validate that the architecture is practical in Rust.

Investigate the following technologies and their current maintenance status:

* Tokio.
* Crossbeam.
* Rayon.
* bytes.
* serde.
* serde_json.
* uuid.
* sqlparser.
* pest or nom.
* RocksDB Rust bindings.
* redb.
* Fjall.
* OpenRaft.
* Tonic.
* Axum.
* tracing.
* metrics.
* Prometheus.
* Criterion.
* Proptest.
* Miri.
* Loom.

Do not introduce dependencies without understanding their trade-offs.

10.1 Shard-per-core execution

Investigate ScyllaDB’s shard-per-core architecture.

Possible model:

Database Process
    |
    +-- Core 0
    |     +-- Shard 0
    |     +-- Local partitions
    |     +-- Local cache
    |     +-- Local indexes
    |
    +-- Core 1
    |     +-- Shard 1
    |     +-- Local partitions
    |     +-- Local cache
    |     +-- Local indexes
    |
    +-- Core 2
          +-- Shard 2
          +-- Local partitions
          +-- Local cache
          +-- Local indexes

Investigate:

* CPU affinity.
* Memory ownership.
* Cross-core messaging.
* Lock contention.
* Bounded queues.
* Batch processing.
* Async I/O.
* Cache locality.
* NUMA considerations.

Do not create an asynchronous task for every small storage operation.

Use synchronous local execution where appropriate and asynchronous coordination for I/O, networking, and cross-shard work.

10.2 Modular Rust architecture

Propose a modular Rust workspace.

An initial candidate:

reduntdb/
├── Cargo.toml
├── Makefile
├── README.md
├── TASKS.md
├── .checkpoint.md
├── docs/
│   ├── research/
│   ├── architecture/
│   ├── decisions/
│   ├── benchmarks/
│   └── experiments/
├── crates/
│   ├── redunt-core/
│   ├── redunt-types/
│   ├── redunt-catalog/
│   ├── redunt-record/
│   ├── redunt-schema/
│   ├── redunt-storage/
│   ├── redunt-index/
│   ├── redunt-tx/
│   ├── redunt-wal/
│   ├── redunt-query/
│   ├── redunt-projection/
│   ├── redunt-partition/
│   ├── redunt-replication/
│   ├── redunt-cluster/
│   ├── redunt-router/
│   └── redunt-server/
├── examples/
└── benchmarks/

This is only a proposed structure.

Validate whether each crate deserves to exist.

Avoid excessive fragmentation and unnecessary abstractions.

Prefer a modular monolith for Phase 0.

Do not introduce microservices.

⸻

11. Phase 0 Practical Coding Experiments

Research alone is insufficient.

Build sample implementations in Rust to validate the most important architectural assumptions.

Do not build the entire database.

Each experiment should be independently executable, measurable, and documented.

Experiment 1: Record Storage

Implement a small record storage prototype.

Features:

* UUIDv7 IDs.
* Typed fields.
* JSON metadata.
* Binary serialization.
* Schema version.
* Record version.
* Insert.
* Get by ID.
* Update.
* Delete.
* Batch insert.

Compare at least one existing embedded storage engine against a custom encoding or storage prototype.

Measure:

* Insert throughput.
* Read throughput.
* Update throughput.
* Delete throughput.
* Memory consumption.
* Disk consumption.
* Encoding and decoding cost.

Experiment 2: Indexing

Implement or evaluate:

* Primary ID index.
* Hash index.
* B-tree or ordered index.
* Composite index.
* Range queries.

Benchmark:

* Random lookup.
* Ordered lookup.
* Prefix lookup where applicable.
* Composite filtering.
* Range scans.
* Index creation.
* Index update overhead.

Compare indexed and unindexed query execution.

Experiment 3: Transaction and WAL

Build a minimal transactional prototype.

Features:

* WAL.
* Atomic batch writes.
* Commit.
* Abort.
* Recovery after simulated crash.
* Record versions.
* Basic optimistic concurrency control.

Evaluate whether the chosen storage engine can support the intended transaction architecture.

Do not claim ACID compliance based on a simple successful write test.

Document exactly which guarantees are implemented and which are missing.

Experiment 4: Projection Engine

This is the most important experiment.

Create sample source records:

users
orders
order_items

Build a physical projection:

order_flat

Implement:

* Projection schema declaration.
* Source-to-projection field mappings.
* Column lineage metadata.
* Initial backfill.
* Incremental source updates.
* Delete propagation.
* Computed fields.
* Dependency lookup.
* Projection indexes.
* Projection lag tracking.

Test this scenario:

1. Insert a user.
2. Insert an order.
3. Insert multiple order items.
4. Build the projection.
5. Update the user’s name.
6. Verify dependent projection values are updated.
7. Update an order total.
8. Verify only affected projection fields are recomputed.
9. Delete an order item.
10. Verify relevant aggregates are updated.
11. Simulate process interruption.
12. Recover and verify synchronization correctness.

Measure:

* Projection creation time.
* Backfill throughput.
* Incremental update throughput.
* Write amplification.
* Read latency.
* Projection lag.
* Memory consumption.
* CPU consumption.

Compare full recomputation against incremental maintenance.

Experiment 5: Query-backed fields

Prototype:

order_flat.all_items

The field must not embed every child record.

Implement a query-backed resolver that supports:

* Indexed filtering.
* Sorting.
* Pagination.
* Keyset cursors.
* Limits.
* Query timeouts.

Generate a dataset with at least one million child records.

Test retrieving the first 100 records, next 100 records, and random pages.

Measure query latency and memory usage.

Compare indexed and unindexed retrieval.

Experiment 6: Concurrency

Investigate:

* Multiple writers.
* Multiple readers.
* Read/write contention.
* Lock contention.
* Shard-per-core execution.
* Bounded message queues.
* Batch writes.

Run concurrent workloads with different thread counts.

Measure throughput scaling and latency.

Experiment 7: Partitioning

Build a local virtual-partition simulator.

Features:

* Stable hashing.
* Virtual partition IDs.
* Partition maps.
* Logical-to-physical placement.
* Partition ownership epochs.
* Simulated node membership.
* Partition migration.

Test adding and removing nodes.

Measure how many records need to move under different placement algorithms.

Do not implement production distributed replication yet.

Experiment 8: Replication feasibility

Study and prototype a minimal replication workflow.

Evaluate:

* WAL shipping.
* Raft integration.
* Snapshot transfer.
* Leader/follower behavior.
* Recovery after leader failure.

Prefer testing an established Raft implementation over writing a complete consensus algorithm from scratch.

Document the performance cost and architectural implications.

⸻

12. Performance Benchmarking

Performance is a primary architectural concern.

Do not optimize based on intuition.

Establish repeatable benchmarks.

12.1 Benchmark dimensions

Measure:

* Records inserted per second.
* Records read per second.
* Records updated per second.
* Records deleted per second.
* Batch write throughput.
* Random read latency.
* Indexed query latency.
* Range scan throughput.
* Projection maintenance throughput.
* Projection lag.
* WAL throughput.
* Recovery time.
* Index size.
* Storage size.
* Memory consumption.
* CPU utilization.
* Allocation count where practical.
* Write amplification.

Report:

* p50.
* p95.
* p99.
* Maximum latency where meaningful.
* Throughput.
* Dataset size.
* Hardware.
* Operating system.
* Rust version.
* Dependency versions.
* Benchmark configuration.

12.2 Benchmark datasets

Use multiple dataset sizes.

At minimum:

10,000 records
100,000 records
1,000,000 records
10,000,000 records where hardware permits

For projections, include:

* Small one-to-one relationships.
* One-to-many relationships.
* Large fan-out relationships.
* High-update source records.
* Large child collections.
* Multiple dependent projections.

Do not extrapolate results from 10,000 records to 100 million records.

12.3 Comparisons

Where practical, compare prototypes with:

* RocksDB.
* redb or Fjall.
* PostgreSQL.
* MongoDB.
* SQLite for embedded workloads.
* Materialize for projection-related workloads.

Ensure comparisons are fair.

Use equivalent:

* Hardware.
* Dataset sizes.
* Data types.
* Indexes.
* Durability settings.
* Query patterns.
* Transaction guarantees.

Do not compare a durable transaction against an unsafe, non-durable write and declare the latter faster.

Do not fabricate benchmark results.

If a comparison cannot be performed, document why.

⸻

13. Architecture Decisions and Research Questions

Phase 0 must resolve or explicitly defer the following questions.

Storage

1. Should ReduntDB initially use RocksDB, redb, Fjall, or a custom engine?
2. Should storage be LSM-first or B-tree-first?
3. What binary record encoding should be used?
4. How should schema evolution work?
5. How should large values be stored?

Transactions

6. What is the default transaction scope?
7. Which isolation guarantees are practical?
8. Should distributed transactions be supported initially?
9. How should source transactions and asynchronous projections interact?
10. How should crash recovery work?

Projections

11. How should projection dependencies be represented?
12. How should column lineage be represented?
13. How should incremental updates be computed?
14. How should high-fan-out updates be processed?
15. How should projection backfill coexist with live writes?
16. How should projection schema changes work?
17. How should projection lag be exposed?
18. How should query-backed fields be represented?
19. Should projections have their own partition strategy?
20. How should projection rebuilds be performed safely?

Indexing

21. Which index types should be implemented first?
22. How should index updates interact with WAL?
23. Should indexes be local to partitions?
24. How should index statistics be collected?
25. How should index creation and rebuilding work?

Distribution

26. How many virtual partitions should be used?
27. How should routing work?
28. How should replicas be placed?
29. Should Raft be used per partition group?
30. How should partitions migrate?
31. How should large tenants be distributed?
32. How should hot partitions be detected and split?

Execution

33. Should the execution engine be shard-per-core?
34. How should cross-shard execution work?
35. How should CPU affinity be managed?
36. How should memory and cache ownership work?
37. How should async and synchronous execution be separated?

Every architectural decision must include:

* The problem.
* Candidate approaches.
* Advantages.
* Disadvantages.
* Performance implications.
* Operational implications.
* Recommended approach.
* Confidence level.
* Evidence and references.
* Whether the decision is final or provisional.

⸻

14. What Phase 0 Must NOT Do

Do not:

* Build a complete production database.
* Implement every index type.
* Implement a complete SQL engine.
* Implement distributed transactions without validating the local transaction model.
* Write a custom Raft implementation.
* Write a custom LSM engine without comparing existing implementations.
* Introduce microservices.
* Introduce unnecessary networking layers.
* Assume every feature needs to be distributed immediately.
* Use JSON as the mandatory physical encoding.
* Embed huge child collections in projection records.
* Recompute entire projections for every source update.
* Introduce mandatory foreign keys.
* Require normalization.
* Assume every projection update must be synchronous.
* Sacrifice correctness to improve benchmark numbers.
* Invent benchmark results.
* Treat theoretical performance as measured performance.
* Overengineer features without a measurable reason.

Phase 0 should produce working prototypes and evidence, not a half-finished production database.

⸻

15. Required Documentation

All findings must be recorded in the repository.

Create:

docs/
├── research/
│   ├── mongodb.md
│   ├── postgresql.md
│   ├── yugabytedb.md
│   ├── cockroachdb.md
│   ├── materialize.md
│   ├── scylladb.md
│   ├── foundationdb.md
│   ├── tikv.md
│   └── storage-engine-comparison.md
│
├── architecture/
│   ├── reduntdb-overview.md
│   ├── data-model.md
│   ├── record-format.md
│   ├── storage-engine.md
│   ├── indexing.md
│   ├── transaction-model.md
│   ├── projection-engine.md
│   ├── query-execution.md
│   ├── distributed-architecture.md
│   ├── partitioning.md
│   ├── replication.md
│   └── rust-architecture.md
│
├── decisions/
│   ├── ADR-001-storage-engine.md
│   ├── ADR-002-record-identifiers.md
│   ├── ADR-003-record-format.md
│   ├── ADR-004-indexing.md
│   ├── ADR-005-transaction-model.md
│   ├── ADR-006-projection-engine.md
│   ├── ADR-007-partitioning.md
│   └── ADR-008-concurrency-model.md
│
├── experiments/
│   ├── record-storage.md
│   ├── indexing.md
│   ├── transactions.md
│   ├── projections.md
│   ├── query-mimic.md
│   ├── concurrency.md
│   ├── partitioning.md
│   └── replication.md
│
└── benchmarks/
    ├── methodology.md
    ├── environment.md
    ├── results.md
    └── conclusions.md

Adjust the document structure if research demonstrates a better organization.

All research documents must contain references to their original sources.

All benchmark documents must contain reproducible instructions.

All architectural decisions must distinguish facts, assumptions, and recommendations.

⸻

16. Development Standards

If an existing repository is provided:

1. Inspect the entire relevant project structure.
2. Read README and existing documentation.
3. Read TASKS.md if present.
4. Read .checkpoint.md if present.
5. Preserve existing work.
6. Do not overwrite existing implementation without understanding it.

.checkpoint.md is the authoritative interruption and recovery document.

TASKS.md must inventory outstanding work and progress.

Maintain both as Phase 0 progresses.

Required Makefile

The project must have:

make dev
make kill
make check

Requirements:

* make dev starts the required development processes.
* make kill terminates processes started by development commands.
* make dev must invoke make kill before initializing the development environment.
* make check runs formatting, linting, type checking where applicable, and tests.
* Include any additional useful commands such as make test, make bench, and make clean.

Use strict Rust typing.

Avoid unnecessary unwrap() and expect() in production paths.

Use structured errors.

Add unit tests and integration tests.

Do not leave critical functionality as TODOs or fake implementations.

For experimental features, clearly identify prototype limitations.

Keep the implementation modular and maintainable.

⸻

17. Phase 0 Deliverables

At the end of Phase 0, provide the following.

Deliverable A: Research Report

A comprehensive comparison of existing databases and their internal architectures.

Identify the best concepts to adopt and explain why.

Deliverable B: ReduntDB Architecture Specification

A coherent technical architecture covering:

* Data model.
* Record format.
* Storage engine.
* Indexing.
* Transactions.
* Projection engine.
* Query execution.
* Partitioning.
* Replication.
* Concurrency.
* Recovery.

Deliverable C: Rust Prototypes

Working sample implementations of the highest-risk architectural concepts.

Prioritize:

1. Record storage.
2. Indexing.
3. WAL and transactional writes.
4. Physical projections.
5. Incremental projection maintenance.
6. Query-backed fields.
7. Concurrency.
8. Virtual partitioning.

Deliverable D: Benchmark Report

Actual measurements with reproducible instructions.

Explain bottlenecks and performance trade-offs.

Deliverable E: Architecture Decision Records

Document each major decision, alternatives, trade-offs, and confidence.

Deliverable F: Phase 1 Roadmap

Create a practical implementation roadmap for turning the validated prototypes into the first functional ReduntDB database.

Break it down into:

* Storage foundation.
* Transaction foundation.
* Indexing.
* Query execution.
* Projection engine.
* Single-node database.
* Distributed partitioning.
* Replication.
* Cluster management.
* Operational tooling.

Include dependencies and acceptance criteria.

⸻

18. Definition of Success

Phase 0 is successful when:

1. We understand how relevant existing databases work internally.
2. We have identified proven technologies worth reusing.
3. We have a defensible architecture for ReduntDB.
4. We have validated the record storage model with working Rust code.
5. We have validated at least one sophisticated indexing strategy.
6. We have demonstrated transactional writes and recovery in a prototype.
7. We have demonstrated physical projection creation and incremental updates.
8. We have demonstrated query-backed access to a large collection without embedding it.
9. We have tested concurrency and measured scaling behavior.
10. We have investigated virtual partitioning and distributed replication.
11. We have reproducible benchmark results.
12. We have documented limitations and unresolved engineering risks.
13. We have a realistic Phase 1 implementation plan.

The final objective is not to prove that ReduntDB is faster than every existing database.

It is to determine whether our architecture can provide a compelling combination of:

* Fast writes.
* Fast indexed reads.
* Efficient denormalized reads.
* Incrementally maintained physical projections.
* Predictable transactional guarantees.
* Configurable consistency.
* Horizontal scalability.
* Efficient multicore execution.
* Low operational complexity.

⸻

19. Execution Instructions

Work in a research-first sequence.

Do not start by implementing the database.

Follow this order:

Step 1: Inspect the environment and repository.

Step 2: Establish the research plan and source inventory.

Step 3: Research existing database architectures.

Step 4: Produce a preliminary ReduntDB architecture proposal.

Step 5: Identify high-risk assumptions and unresolved questions.

Step 6: Design isolated Rust experiments.

Step 7: Implement the prototypes.

Step 8: Benchmark and analyze the results.

Step 9: Refine the architecture based on actual findings.

Step 10: Produce final documentation, ADRs, and Phase 1 roadmap.

If a major architectural decision is uncertain, investigate it rather than guessing.

If two approaches are viable, implement small comparative experiments where practical.

Do not hide negative results. A failed experiment is valuable if it prevents an expensive architectural mistake.

Keep the research, prototypes, and documentation synchronized.

At every interruption, update .checkpoint.md and TASKS.md.

Final instruction

Think like an engineer designing a database that must eventually handle millions or billions of records across multiple machines.

Do not optimize only for a laptop benchmark.

Do not overcomplicate the initial implementation either.

Build the smallest experiments that can validate the largest architectural risks.

ReduntDB should be designed around flat records, sophisticated indexes, first-class physical projections, transactional source data, configurable consistency, and distributed execution. The purpose of Phase 0 is to prove that this combination is technically sound, measurable, and worth building.

⸻

20. Phase 1 — Official Development Roadmap

Phase 0 is complete: all ten Phase 0 milestones (M1–M10) are implemented and recorded in
`TASKS.md` §A–§G and `.checkpoint.md`. **Phase 1 is the official development roadmap and the
tracking baseline from this point forward.** Its purpose is to turn the validated Phase 0
prototypes, feasibility models, and harnesses into a coherent, correct, measured, operable,
and finally *actually distributed* ReduntDB.

This section is the roadmap of record. Detailed component acceptance criteria live in
`docs/plans/architecture/phase-1-roadmap.md` (Deliverable F) and are referenced — not
duplicated — below. Progress is tracked in `TASKS.md` §H and `.checkpoint.md`.

20.1 Relationship to the Phase 0 workstreams

The ten workstreams **WS1–WS10** in `docs/plans/architecture/phase-1-roadmap.md` are the
component-level plan; they were implemented as Phase 0 milestones **M1–M10**. The Phase 1
milestones **P1.1–P1.6** below are the *integration and validation* axis: they do not
introduce new subsystems so much as **connect** the existing single-node subsystems, **prove**
them correct under failure, **measure** them, **harden** them for operations and security, and
finally make them **distributed** with real consensus. Both views must remain consistent with
the canonical decisions in `docs/plans/architecture/reduntdb-overview.md` and ADR-001…ADR-009.

Comparison of the two axes:

| Phase 1 milestone | Connects / validates | Component workstreams involved |
|-------------------|----------------------|-------------------------------|
| P1.1 End-to-End Integration | all single-node subsystems | WS1–WS6, WS10 |
| P1.2 Correctness and Fault Injection | single-node correctness under failure | WS2–WS6 |
| P1.3 Performance Validation | reproducible benchmark evidence | WS1–WS6 |
| P1.4 Production Operations | single-node hardening + security | WS6, WS10 |
| P1.5 Distributed Execution | actual multi-node execution | WS7–WS9 |
| P1.6 Distributed Correctness | cluster consistency, replication, recovery | WS7–WS9 |

20.2 Status vocabulary (no over-claiming)

Every ReduntDB capability is classified as exactly one of the following. This vocabulary is
authoritative and must be used consistently in `PLAN.md`, `TASKS.md`, and `.checkpoint.md`.

* **Implemented Phase 0 functionality** — code that works end to end in the single-node
  process: record storage and codec (`redunt-core`, `redunt-storage`), independent indexes
  (`redunt-index`), MVCC/WAL/OCC transactions (`redunt-tx`), the physical projection engine
  (`redunt-projection`), query execution including `QUERY MIMIC` (`redunt-query`), the
  single-node wire protocol + shard-per-core runtime (`redunt-server`), and the operational
  tooling (`redunt-ops`, the server ops surface, `redunt-cli`).
* **Phase 0 feasibility models and harnesses** — deterministic models that validate an idea but
  are **not** wired into the request path: distributed partitioning (**M7** —
  placement/routing + migration simulator), replication (**M8** — per-partition log-shipping
  simulator + encoded consistency/durability contract; **no** consensus), and cluster
  management (**M9** — control-plane model). These are stepping stones, not components
  (`phase-1-roadmap.md` §6).
* **Phase 1 planned work** — the six milestones P1.1–P1.6 below. **None is started**, and none
  may be marked complete on the strength of an existing crate, simulator, or isolated test.
* **Not yet production-ready** — everything in this repository. The Phase 0 prototypes are
  throwaway validation artifacts; the single-node process is operable but unhardened (no
  authentication/TLS, no structured tracing); and the distributed layers are models only.

20.3 Known limitations carried into Phase 1

These limitations are known and accepted; each is addressed by a specific milestone below.

* Partition routing and cluster control-plane management are **not yet connected to the actual
  server request path**.
* Replication remains a **feasibility harness, not production consensus**.
* **Structured tracing is not implemented.**
* **Some operational metrics remain unexposed.**
* **Exp4–Exp7 benchmark results remain pending.**

Per-milestone honesty boundaries are recorded in `TASKS.md` §F and `.checkpoint.md`.

20.4 Phase 1 milestones

| # | Name | Objective |
|---|------|-----------|
| P1.1 | End-to-End Integration | Integrate all single-node subsystems |
| P1.2 | Correctness and Fault Injection | Validate correctness under failures |
| P1.3 | Performance Validation | Establish reproducible benchmark evidence |
| P1.4 | Production Operations | Harden single-node operations and security |
| P1.5 | Distributed Execution | Implement actual multi-node execution |
| P1.6 | Distributed Correctness | Validate consistency, replication and recovery |

Each milestone below states its objective, scope, requirements, and **completion gates**. A
milestone is complete only when **every** completion gate is satisfied and **explicitly
accepted** (§20.10).

20.5 P1.1 — End-to-End Integration

**Objective.** Integrate all single-node subsystems so the complete path — wire protocol →
shard runtime → transactions → indexes → projections → query → ops surface — works end to end
against the real components, with no stub or placeholder path remaining.

**Scope.** Connect what the single-node process currently defers (`TASKS.md` §F.5–§F.9, M6/M10
honesty boundaries):

* a commit-time **index-maintenance hook** in the M3 transaction manager, so index DDL over the
  wire actually maintains indexes on write;
* **index DDL and projection DDL over the wire**, so a table no longer plans against an empty
  index set (a correct but silent full scan);
* server-side **projection maintenance** invoked from the write path, with lag derived from real
  state (the runtime currently reports an explicit empty projection list);
* the **query planner** planning against the real index set the DDL installed;
* the **CLI and ops surface** reflecting the real database.

**Requirements.** No mock or placeholder implementations for core functionality; the existing
transaction, persistence, and durability guarantees are preserved; strict Rust typing;
`make check` green.

**Completion gates.**

1. WS6 acceptance 1 is met in the strict sense: a client can create tables, insert/read/update
   records, **create indexes and projections**, and query, all via the wire protocol.
2. A created index is **used** by a subsequent query — no silent full scan when an index exists.
3. A created projection is **incrementally maintained** on writes, and its lag is reported from
   real state.
4. No stub, TODO, or placeholder remains on the integrated path.
5. `make check` green; `PLAN.md`, `TASKS.md`, and `.checkpoint.md` updated.

20.6 P1.2 — Correctness and Fault Injection

**Objective.** Validate correctness under failures across the integrated single-node system, not
only at the transaction layer.

**Scope.** Extend the real child-process fault harness established in M3
(`REDUNT_FAULT_POINT`, `SIGABRT`) across the integrated path and define a **fault matrix** that
includes, at minimum: crash before the WAL write, after begin, after WAL sync before apply,
after apply, during replay, during checkpoint; crash during an index update; crash during
projection maintenance; crash during backup/restore.

**Requirements.** Faults are induced with **real process termination**, never simulated by
panics (`TASKS.md` §F.2). Recovery must be idempotent and must not panic.

**Completion gates.**

1. Every fault point in the matrix has an automated test.
2. After recovery from any fault: all **committed** transactions survive and **no uncommitted**
   transaction is visible (the M3 invariant, now across the whole system).
3. Indexes and projections are **consistent with source** after recovery.
4. Recovery is **idempotent** under repeated crash/recover cycles.
5. A written correctness report records the matrix, the invariants, and any residual gaps.

20.7 P1.3 — Performance Validation

**Objective.** Establish reproducible benchmark evidence for the single-node system, completing
the benchmark report (`PLAN.md` §12).

**Scope.** Measure the §12.1 dimensions and close the pending cells
(`docs/plans/benchmarks/results.md`): Experiment 4 (incremental maintenance vs recompute,
fan-out, lag), Experiment 5 (query-backed fields at ≥1M children), Experiment 6 (core scaling),
Experiment 7 / REC-3 (partition count and hashing spread), REC-4 (UUIDv7 storage + hotspot),
REC-5 (core scaling), REC-6 (record-format reference evaluation); larger tiers (100k / 1M /
10M) where feasible.

**Requirements.** Every measurement is **reproducible** and recorded with its dataset,
hardware, OS, Rust version, dependency revisions, and configuration; percentiles
(p50/p95/p99/max) and throughput are reported; **no number is fabricated or estimated**.

**Completion gates.**

1. Every §12.1 dimension has either a measured value or an **explicit, justified** N/A.
2. The Exp4–Exp7 cells in `results.md` are filled and `conclusions.md` is updated.
3. `methodology.md` + `environment.md` fully describe how to reproduce every recorded number.
4. Benchmark configurations and dataset sizes are recorded alongside the numbers.

20.8 P1.4 — Production Operations

**Objective.** Harden the single-node process for production-like operations and security.

**Scope.**

* **Structured `tracing` logs** (the configuration knobs already exist; only the wire/metrics/
  health surface is currently wired).
* The **remaining §8 recovery metrics** — `wal_bytes_replayed`, `frames_replayed`,
  `checkpoint_lsn` — which requires extending the WAL replay API to expose them (nothing is
  invented in the meantime).
* **Wire authentication and TLS**, and **connection pooling**.
* Hardened configuration, an operator **runbook**, and operationalized backup/restore.

**Requirements.** Tracing, auth, and TLS must be **real** implementations, not placeholders; the
§8 metric names must match `docs/plans/architecture/recovery.md`.

**Completion gates.**

1. WS10 acceptance (all four items) holds with tracing included: all §8 recovery and §12
   benchmark metrics this process measures are emitted and scrapeable; health/readiness reflect
   real state; an operator can inspect projection lag and partition placement; backup/restore is
   verified by a test.
2. The wire is **authenticated and encrypted**.
3. Structured logs are emitted and observable.
4. An operator runbook documents startup, inspection, backup/restore, and failure handling.

20.9 P1.5 — Distributed Execution

**Objective.** Implement **actual** multi-node execution: wire the partitioning layer, the
cluster control plane, and real replication into the server's request path so that multiple
nodes work together.

**Scope.**

* A **node transport** and **VP-based cross-node routing** in the request path.
* The **control plane driving live placement** and rebalancing from the immutable map snapshot.
* **Replication via an established consensus library** (OpenRaft or `etcd-io/raft` — verified in
  the Experiment 8 spike), replacing the M8 simulator: per-partition Raft groups, quorum writes,
  leader-based writes, follower reads with reported lag, log compaction + snapshot transfer, and
  membership change.

**Requirements.** **No custom Raft** (`replication.md` §10); **no distributed transactions**
(still deferred, ADR-005); colocated single-partition writes remain the fast path.

**Completion gates** (WS7 + WS8 + WS9 acceptance criteria, met in the *running* multi-node
process rather than in a model).

1. A write is durable on a quorum (2/3) and survives one replica loss.
2. Leader failure triggers election; the partition resumes **without committed-data loss**.
3. A far-behind replica catches up by snapshot, then by incremental log.
4. There is **no single global consensus group**; each partition group is independent.
5. Placement spreads replicas across failure domains, and node join/leave triggers **safe
   migration** (snapshot → catch-up → epoch bump → activate → retire).
6. Routing is **never** `hash % node_count`, and stale owners are fenced by epoch.
7. The control plane is off the ordinary write path; single-partition writes remain the fast path.

20.10 P1.6 — Distributed Correctness

**Objective.** Validate consistency, replication, and recovery across the cluster.

**Scope.** Cluster-scale fault injection and invariant validation: node crash, network partition
/ split-brain, replica loss, rolling restarts, rebalancing under load; validation of advertised
read consistency (linearizable leader/lease reads; bounded-stale follower reads); recovery and
rebalance convergence; cluster-wide backup/restore; and scale/load validation.

**Requirements.** A **real multi-node test harness** (no mocks); the encoded consistency/
durability contract is enforced by tests; every failure mode has a test.

**Completion gates.**

1. The defined failure scenarios complete with **no committed-data loss** and **no split-brain**
   (ownership fencing is verified).
2. Reads satisfy the consistency they advertise; follower reads never overstate freshness.
3. Recovery and rebalancing **converge** under load without data loss.
4. A written distributed-correctness report records the scenarios, the checked invariants, and
   residual risks.

20.11 Sequencing and acceptance

Dependencies are ordered: **P1.1 → P1.2 → P1.3 → P1.4 → P1.5 → P1.6**. A milestone may be worked
only after the previous milestone's completion gates are satisfied and **explicitly accepted**.
No Phase 1 milestone is completed, in progress, or blocked at the time of this registration —
**all six are Not started** (`.checkpoint.md`).

20.12 Permanent project rules

These rules are permanent and apply to every phase. Component architecture is governed by §10
and development standards by §16; the rules below are added by the Phase 1 registration.

Development and repository rules

* Preserve the **modular-monolith** architecture.
* Use **strict Rust typing**.
* Preserve existing **transaction, persistence, and durability guarantees**.
* **No mock or placeholder implementations** for core functionality.
* Keep `make dev`, `make kill`, and `make check`.
* `make dev` must invoke `make kill` before startup.
* `make kill` must terminate **only ReduntDB-owned processes**.
* Run `make check` for every completed implementation milestone.
* Update `PLAN.md`, `TASKS.md`, and `.checkpoint.md` after **every** milestone.
* Do **not** begin the next milestone without **explicit acceptance** of the previous one.

Permanent one-pull-request rule (superseded for Phase 2 onward — see §21.7)

ReduntDB maintains **exactly one** existing project pull request throughout its entire
development lifecycle.

* Never create another pull request.
* Never create another development branch.
* Never create a draft or replacement pull request.
* Never force-push or rewrite history.
* Never merge without explicit authorization.
* All milestone commits must continue updating the same existing pull request.

⸻

21. Phase 2 — Durable Consensus, Distributed Operations and Database Maturity

> **This section is the Phase 2 roadmap of record.** It supersedes nothing in §20 except the
> single-pull-request rule, which §21.7 replaces with a phase-based policy. The Phase 2 directive
> in full (milestone scope, requirements, completion gates) is the specification this section
> summarizes; §21 is the tracking baseline.

Phase 1 is complete and merged into `main` (PR #4). Phase 2 is the **current phase**. Its purpose
is **not** to add features: it is the transition from an *implemented* distributed database to a
database with **durable consensus, deterministic recovery, a controlled storage lifecycle,
observable cluster operations, and evidence-backed performance**.

The priorities, in order:

1. Durable Raft log, hard state, and snapshot persistence.
2. Deterministic recovery after process crashes and supported node failures.
3. Storage lifecycle management, including MVCC version reclamation.
4. Distributed operational visibility and control.
5. Sustained distributed reliability and performance validation.
6. Carefully scoped advanced transactions and data-access capabilities.

Do not prioritize SQL syntax or JOIN support over durability and recovery. Do not claim production
readiness merely because tests pass.

21.1 Relationship to the Phase 1 workstreams

Phase 1 connected the Phase 0 subsystems and made them distributed (WS1–WS10 →
`docs/plans/architecture/phase-1-roadmap.md`). Phase 2 **hardens the guarantees** of that result:
it replaces the in-memory consensus state with durable storage (`P2.1`), reintroduces the deferred
storage-lifecycle work (`P2.2`), makes the cluster operable (`P2.3`), validates sustained
distributed behaviour (`P2.4`), and only then evaluates advanced transactions and data-access
capabilities (`P2.5`, `P2.6`). Both views must remain consistent with
`docs/plans/architecture/reduntdb-overview.md` and ADR-001…ADR-009.

| Phase 2 milestone | Hardens / extends | Phase 1 result it starts from |
|-------------------|-------------------|-------------------------------|
| P2.1 Durable Consensus and Distributed Recovery | durability + recovery of replication | P1.5d Raft path (`redunt-replica/src/consensus.rs`) |
| P2.2 Storage Lifecycle and Version Reclamation | storage lifecycle | P1.1/P1.2 single-node storage + WAL |
| P2.3 Distributed Operations and Control Plane | cluster operability | P1.4 ops surface + P1.5c control plane |
| P2.4 Distributed Resilience and Performance | sustained reliability + measured performance | P1.6 harness + P1.3 benchmarks |
| P2.5 Advanced Transaction Capabilities | transaction efficiency + isolation | P1.1 commit protocol |
| P2.6 Data Access and Adaptive Partitioning | query capability + hotspot handling | P1.1 query path + P1.5b routing |

21.2 Status vocabulary (no over-claiming)

The §20.2 vocabulary is extended for Phase 2. Every Phase 2 capability is classified as exactly
one of: **Implemented** · **Tested** · **Gate-green** · **Accepted** · **Deferred** · **Blocked** ·
**Not claimed**. A capability may be **implemented** and **tested** yet still **not accepted**;
`make check` passing is never sufficient for **accepted** (§21.6).

21.3 Known limitations carried into Phase 2

These are the Phase 1 boundaries Phase 2 must address. They are recorded in `TASKS.md` §H and
`.checkpoint.md` and must not be silently reclassified as complete.

*Durability and consensus.* The Raft log and hard state are **in-memory** (`MemStorage`); the log
is **not** wired to the durable WAL in the data path; engine-snapshot integration is **not**
established; power-loss durability is **not** demonstrated; distributed-path performance is
**not** established.

*Storage lifecycle.* MVCC garbage collection and version reclamation are **deferred**; WAL
lifecycle management and advanced checkpointing remain **incomplete**; group commit is
**deferred**.

*Distributed operations.* Cluster-wide operational visibility is **incomplete**; placement
history, cluster-wide lag reporting, retention, alerting and dashboards are **not implemented**;
control-plane self-replication is **not implemented**; hotspot detection and live virtual-partition
splitting are **not implemented**.

*Transactions.* Snapshot isolation is supported; **serializable isolation is deferred**;
distributed transactions and 2PC are **not implemented**; cross-partition atomic commit is **not
supported**.

*Reliability and validation.* No long-duration soak test has been **completed**; the network fault
model does **not** cover all realistic conditions; distributed throughput and latency guarantees
are **not established**.

21.4 Phase 2 milestones

| # | Name | Primary objective |
|---|------|-------------------|
| P2.1 | Durable Consensus and Distributed Recovery | Persist Raft state and prove durable distributed commits |
| P2.2 | Storage Lifecycle and Version Reclamation | Implement safe MVCC GC, WAL lifecycle, and storage maintenance |
| P2.3 | Distributed Operations and Control Plane | Make cluster operations observable, recoverable, and manageable |
| P2.4 | Distributed Resilience and Performance | Validate sustained workloads, network faults, and quorum performance |
| P2.5 | Advanced Transaction Capabilities | Evaluate and implement group commit and stronger isolation |
| P2.6 | Data Access and Adaptive Partitioning | Improve query capabilities, hotspot handling, and partition management |

Each milestone is executed **sequentially**; a milestone may not begin before the previous one's
completion gate is satisfied and **explicitly accepted** (§21.6). Per-milestone scope,
requirements, and completion gates are as specified by the Phase 2 directive; progress is tracked
in `TASKS.md` §I and `.checkpoint.md`.

21.5 P2.1 — Durable Consensus and Distributed Recovery

**Objective.** Eliminate the in-memory Raft persistence limitation and establish a durable
consensus implementation integrated with ReduntDB's actual storage and transaction lifecycle.

**Scope.** A persistence-architecture audit (`crates/redunt-replica/src/consensus.rs`,
`redunt-storage`, `redunt-tx`, WAL, snapshots, recovery, transport, ownership); a **real
persistent Raft storage backend** (log entries, hard state, term, vote, commit index, snapshot
metadata + contents, membership configuration, applied index) that preserves Raft's required
persistence ordering; an explicit **consensus ↔ application-state ordering** contract (proposal →
log persistence → quorum replication → commit advancement → state-machine application → database
transaction application → client acknowledgement); durable **snapshot and compaction
integration**; real **node restart and rejoin** recovery; a written **durability contract**; and
**fault-injection validation** at every persistence and application boundary using real child
processes and real persistent storage.

**Non-goals.** `MemStorage` may remain in isolated tests only. Performance is not claimed here
(the quorum-write tax is P2.4). No distributed transactions.

**Completion gates.** See the Phase 2 directive P2.1 gate: production Raft storage durable; hard
state and log entries persist correctly; persistence ordering documented and enforced; client
acknowledgement follows the durability contract; snapshot creation and installation durable; log
compaction safe; restart recovers consensus and application state; fault injection covers the
persistence and application boundaries; no committed-data loss within the supported failure model;
no split-brain writes within the tested model; existing distributed tests remain green;
`make check` passes; durability limitations explicitly documented.

**Status (P2.1).** **P2.1.1–P2.1.7 are implemented, tested and gate-green — awaiting explicit
acceptance.** Deliverables: the persistence-architecture audit
(`docs/plans/architecture/phase-2-raft-persistence.md`, P2.1.1); the durable `RaftStore` backend
(`crates/redunt-replica/src/raft_store.rs`, P2.1.2); the enforced consensus↔application-state
ordering (`crates/redunt-replica/src/consensus.rs`, P2.1.3); snapshot/compaction integration
(P2.1.4); real restart/rejoin recovery (P2.1.5); the written per-acknowledgement-mode durability
contract (`docs/plans/architecture/phase-2-durability-contract.md`, P2.1.6); and the multi-process
fault-injection validation (`crates/redunt-replica/tests/raft_faults.rs`, P2.1.7). `make check` is
green; the milestone report is
[`docs/plans/reports/phase2-p2.1-durable-consensus-report.md`](docs/plans/reports/phase2-p2.1-durable-consensus-report.md).
Passing `make check` is **not** acceptance (§21.2): P2.2 must not begin until P2.1 is explicitly
accepted.

21.6 Sequencing and acceptance

Milestones run **P2.1 → P2.2 → P2.3 → P2.4 → P2.5 → P2.6**. Do not execute all milestones in one
uninterrupted operation. After each milestone: run its completion gate; run `make check`; update
the documentation (`PLAN.md`, `TASKS.md`, `.checkpoint.md`, relevant ADRs, `docs/runbook.md`,
reports); commit and push to the Phase 2 pull request; produce a detailed engineering report; and
**stop and wait for explicit acceptance**. Do not begin the next milestone without acceptance. Do
not silently expand a milestone's scope; if a blocking architectural problem appears, stop,
document it, present justified alternatives, recommend one, and wait.

21.7 Permanent project rules (phase-based PR policy)

This replaces the §20.12 "one pull request for the entire lifecycle" rule. The project has moved
from the original single-PR lifecycle to a **phase-based** PR lifecycle.

* **Every future phase has exactly ONE dedicated project pull request.**
* All milestones of a phase are implemented, committed, and pushed through that same pull request.
* Do not create separate PRs for individual milestones, fixes, documentation, tests, or follow-up
  work belonging to the same phase.
* Do not create replacement or draft pull requests; do not close and reopen a PR to create
  another.
* Do not force-push and do not rewrite existing history.
* Do not merge an incomplete phase and do not merge without explicit user authorization.
* The pull request represents the **complete phase**, not an individual milestone, and remains
  open until every milestone is complete and accepted.

Other permanent rules (§20.12) are unchanged: preserve the modular-monolith architecture, strict
Rust typing, explicit error handling, no mock/placeholder implementations for core functionality,
keep `make dev`/`make kill`/`make check` (`make dev` calls `make kill` first; `make kill` terminates
only ReduntDB-owned processes), never trade correctness for benchmark performance, never
acknowledge a write before its required durability conditions are met, never report a quorum
commit that did not happen, never silently discard committed data, and never weaken a consistency
guarantee without explicit documentation and approval.

**Phase 2 pull request status.** This environment can `git push` branches over SSH but has **no
GitHub API access** (`gh`/`hub`/`glab` absent, no token), so the agent cannot open the PR itself.
The Phase 2 branch is `phase2/durable-consensus`; the PR must be opened by the user against it. If
the branch cannot be created or updated, stop and report the limitation — never pretend a PR was
created or updated.
