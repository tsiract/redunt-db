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
