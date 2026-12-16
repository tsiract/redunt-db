# ReduntDB Distributed Architecture (ADR-007)

> Scope: Phase 0 architecture specification for **horizontal scaling** — how ReduntDB keeps
> record identity, routing, and physical location separate, how it splits control plane from
> data plane, how stable hashing and epoch-based routing work, how rebalancing is performed
> safely, and how replication is layered on top. Must stay consistent with
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008); where it disagrees, the
> overview wins.
>
> Primary inputs: `PLAN.md` §8 (Horizontal Scaling), §13 (Q26–Q32); ADR-007. Companion docs:
> [`partitioning.md`](./partitioning.md) (VP mechanics, placement algorithms, worked
> examples) and `replication.md` (Raft detail — deferred).
>
> Status: Phase 0 — documentation. **Provisional** unless a sub-decision is marked *Final*.

---

## 1. Identity ≠ routing ≠ location (`PLAN.md` §8.1)

These are four **separate** concepts. Conflating them is the single most common source of
irreversible distributed-design mistakes.

```
Record ID          -> globally unique, permanent identity       (UUIDv7, ADR-002)
    |
Partition Key      -> maps to a logical virtual partition        (ADR-007)
    |
Partition Map      -> maps virtual partitions to physical nodes  (ADR-007)
    |
Physical Location  -> disk / shard / replica                     (ADR-001, ADR-008)
```

**Fact.** Moving a record between nodes **never changes its ID**. The record ID is the only
stable, portable identifier; partition assignment and placement are derived, mutable routing
state.

| Concept | Stability | Owner |
|---------|-----------|-------|
| Record ID | permanent (for the record's lifetime) | the record (UUIDv7) |
| Partition key | derived from record fields; changes only if those fields change | application/data model |
| Virtual partition (VP) | fixed logical slot, stable | partition map |
| Placement (VP → node) | mutable across rebalances | control plane |
| Physical location | mutable across rebalances/shard moves | data plane node |

**Consequence.** Because identity is decoupled, a rebalance, a node replacement, or a shard
move is a pure **routing** event: no data rewrite of IDs, no client-visible key churn.

---

## 2. Control plane vs. data plane (`PLAN.md` §8.5)

**Recommendation.** ReduntDB separates a low-volume, strongly-consistent **control plane**
from the high-volume **data plane**. Ordinary writes and reads never touch the control plane.

### 2.1 Control plane responsibilities

| Responsibility | Notes |
|----------------|-------|
| Cluster metadata | cluster id, topology epochs, configuration |
| Node membership | join/leave/failure detection of nodes |
| Partition ownership | which node owns each VP, at which epoch |
| Replica placement | which nodes host which VP replicas |
| Schema metadata | table/projection schemas, schema versions |
| Projection definitions | projection DDL + lineage (ADR-006) |
| Rebalancing | deciding what to move and when |
| Topology epochs | monotonic epoch per topology change (fencing) |

### 2.2 Data plane responsibilities

| Responsibility | Notes |
|----------------|-------|
| Record reads/writes | the hot path |
| Local transactions | single-node MVCC + WAL (ADR-005) |
| WAL | durability and replication source |
| MVCC | version chains, snapshot reads |
| Indexes | independent index structures (ADR-004) |
| Storage | substrate access (ADR-001) |
| Query execution | shard-per-core local execution (ADR-008) |
| Replication traffic | per-partition Raft log replication |

**Fact.** The control plane is small and changes rarely (membership, placement); the data
plane is large and changes constantly (every record write). This asymmetry is why they are
separated: putting cluster coordination on the ordinary write path would destroy write
throughput (`PLAN.md` §6.3).

**Assumption.** The control plane can itself be built on a small consensus group (e.g. a
metadata Raft group). This is distinct from *data* replication, which is **per-partition**
(§5) — never a single global consensus group (`PLAN.md` §8.5).

---

## 3. Virtual partitions, stable hashing, epoch-based routing

**Recommendation (implements `PLAN.md` §8.2).**

- A **fixed number of virtual partitions** (candidate **4096**) is created at schema time.
  This count is **independent of the number of physical nodes**.
- Routing hashes the partition key to a VP with a **stable/bounded** hash. ReduntDB must
  **never** use `hash(key) % node_count`: adding or removing a node would remap almost the
  entire dataset.
- A **partition map** (maintained by the control plane) maps `VP id -> (owner node, epoch)`.
- Routing is **epoch-based**: a router caches the partition map tagged with a topology epoch
  and refreshes when it observes a newer epoch.

```
key --hash--> VP id --partition map(epoch)--> owner node
```

Full mechanics, placement algorithms, and worked rebalancing examples live in
[`partitioning.md`](./partitioning.md). This document treats VP assignment as an opaque,
epoch-guarded mapping.

---

## 4. Rebalancing (`PLAN.md` §8.6)

### 4.1 Sequence

```
Node joins
    |
    v
Register node                     (control plane: membership)
    |
    v
Calculate placement               (which VPs move to the new node)
    |
    v
Select partitions
    |
    v
Snapshot transfer                 (copy VP state to new owner)
    |
    v
Replicate concurrent changes      (stream deltas during/after snapshot)
    |
    v
Verify data
    |
    v
Update ownership epoch            (control plane: bump epoch, commit new owner)
    |
    v
Activate new owner
    |
    v
Retire old owner
```

### 4.2 Fencing tokens and ownership epochs

**Fact.** During migration two nodes may momentarily both believe they may serve a VP
("split-brain"). **Recommendation.** Guard against it with two monotonic mechanisms:

| Mechanism | Purpose |
|-----------|---------|
| **Ownership epoch** | incremented each time a VP changes owner; a write is accepted only if presented at the VP's current epoch |
| **Fencing token** | a write carrying an epoch `<=` the last committed epoch is **rejected** by the new owner and by downstream storage |

The ordering guarantee is: *epoch is durably bumped in the control plane **before** the new
owner is activated*, and the old owner's writes at the previous epoch are fenced off. This
is the standard fencing-token pattern (Kleppmann) and mirrors CockroachDB range leases.

### 4.3 Movement minimization

**Fact.** With stable hashing over a fixed VP count, adding one node to `N` moves
approximately `1/(N+1)` of the VPs (~one shard's worth), not the whole dataset. The *minimal
necessary* VPs move (`reduntdb-overview.md` §3.5). See [`partitioning.md`](./partitioning.md)
§4 for the quantitative comparison across placement algorithms.

---

## 5. Replication (overview — details deferred)

**Recommendation (implements `PLAN.md` §8.5).** Replication is **per-partition Raft groups**,
not one global consensus group.

| Aspect | Decision |
|--------|----------|
| Granularity | one Raft group **per virtual partition** |
| Replication factor | **RF = 3** |
| Writes | go through the partition's **leader** |
| Acks | **quorum** (majority of 3 = 2) before commit is acknowledged |
| Log | the data plane's **WAL** is the replication log |
| Follower reads | supported, with lease/fence discipline to avoid stale reads |
| Snapshot transfer | used for new/recovering replicas |
| Membership | failure detection, leader election, replica recovery |

**Fact.** Cross-partition and distributed transactions are **deferred** (ADR-005); Phase 0
validates the local model first. The full Raft design, elections, and recovery protocol are
specified in `replication.md` and are out of scope here.

---

## 6. Colocation, bucketing, and hotspots

### 6.1 Colocation (`PLAN.md` §8.4)

**Recommendation.** Records that are read/written together use the **same logical partition
key** where practical, so they land in the same VP and the same owner node:

```
orders
order_items
order_flat        <- same logical partition key => colocated, local maintenance
```

**Benefit.** Local transactions, local projection maintenance (ADR-006 §11), fewer
cross-partition operations (`PLAN.md` §6.3).

### 6.2 Bucketing large tenants (`PLAN.md` §8.3)

**Fact.** "Do not force every database to partition by tenant ID. A very large tenant can
become a hotspot." **Recommendation.** Keep the default partition key general (not
tenant-mandatory), and when a single tenant's data is too large for one VP, **split it across
VP buckets** (e.g. `tenant_id + bucket(bucket_count)`), spreading its load while preserving
per-bucket ordering.

### 6.3 Hotspot detection and splitting (roadmap)

**Recommendation (provisional).** Phase 0 adds the *hooks* (per-VP load/stat metrics) and a
manual/monitored split path. Automatic hotspot detection + live VP splitting is a
**roadmap** item dependent on the virtual-partition simulator (Experiment 7). See
[`partitioning.md`](./partitioning.md) §6.

---

## 7. Decision records

### DR-007.1 — Separate identity, routing, and location
- **Problem.** If the record ID encodes placement, moving a record changes its key and breaks
  clients/indexes.
- **Candidates.** (a) ID encodes node; (b) ID global, routing separate; (c) shard-local keys.
- **Advantages (b).** Stable IDs, transparent rebalancing, no key churn on migration.
- **Disadvantages (b).** Requires an indirection (partition map) and a routing layer.
- **Performance implications.** One extra hash+lookup on routing; cacheable.
- **Operational implications.** Rebalances are routine; no client-visible key changes.
- **Recommendation.** Adopt (b). **Confidence.** High. **Status.** Final (Phase 1).

### DR-007.2 — Control plane / data plane separation
- **Problem.** Cluster coordination must not sit on the ordinary write path.
- **Candidates.** (a) unified; (b) separated planes.
- **Advantages (b).** Hot path stays local/fast; coordination isolated and small.
- **Disadvantages (b).** Two systems; careful definition of the boundary.
- **Performance implications.** Removes global coordination from writes (`PLAN.md` §6.3).
- **Operational implications.** Control plane can be operated/upgraded independently.
- **Recommendation.** Adopt (b). **Confidence.** High. **Status.** Provisional.

### DR-007.3 — Fixed virtual partitions + stable hashing + epochs
- **Problem.** `hash % node_count` remaps nearly all data when membership changes.
- **Candidates.** (a) modulo; (b) consistent hashing; (c) fixed VPs + stable hash + map.
- **Advantages (c).** Node-count-independent map; ~1/(N+1) movement; epoch-guarded routing.
- **Disadvantages (c).** Map must be maintained and distributed; epoch refresh logic.
- **Performance implications.** Routing is O(1) cached; rebalance moves minimal data.
- **Operational implications.** Adding/removing nodes is routine and bounded.
- **Recommendation.** Adopt (c), VP count candidate 4096. **Confidence.** High (concept),
  Medium (exact count). **Status.** Provisional.

### DR-007.4 — Per-partition Raft, RF=3, quorum writes, follower reads
- **Problem.** Durable, available replication without a global bottleneck.
- **Candidates.** (a) single global consensus; (b) per-partition groups; (c) async
  primary/backup only.
- **Advantages (b).** Scales with partitions; failures are localized; standard, proven.
- **Disadvantages (b).** Many small groups; leader distribution; snapshot cost.
- **Performance implications.** Quorum acks add a network RTT; follower reads reduce leader load.
- **Operational implications.** Standard Raft ops; rebalancing interacts with replica placement.
- **Recommendation.** Adopt (b). **Confidence.** Medium-High. **Status.** Provisional
  (detail deferred to `replication.md`).

### DR-007.5 — Rebalancing with fencing tokens/ownership epochs
- **Problem.** Split-brain during ownership migration.
- **Candidates.** (a) no fencing; (b) lease-only; (c) ownership epochs + fencing tokens.
- **Advantages (c).** Deterministic rejection of stale owners; safe activation ordering.
- **Disadvantages (c).** Requires durable epoch bump before activation; more state.
- **Performance implications.** Negligible on the steady-state path; only during migration.
- **Operational implications.** Safe, observable, retriable migration.
- **Recommendation.** Adopt (c). **Confidence.** High. **Status.** Provisional.

---

## 8. Facts, assumptions, recommendations

- **Facts.** Record ID, partition key, partition map, and physical location are distinct; a
  record's ID never changes on migration; rebalancing must fence stale owners; replication is
  per-partition, never global.
- **Assumptions.** VP count 4096 is sufficient granularity for the target cluster sizes;
  Phase 0 validates placement and migration via simulation only.
- **Recommendations.** Separate planes; fixed VPs + stable hashing + epoch routing;
  per-partition Raft (RF=3); colocation by default; tenant bucketing to avoid hotspots.

## References

- `PLAN.md` §8, §13 (Q26–Q32).
- [`reduntdb-overview.md`](./reduntdb-overview.md) — ADR-002, ADR-005, ADR-007.
- [`partitioning.md`](./partitioning.md) — VP mechanics, placement algorithms, worked examples.
- DeCandia et al., *Dynamo: Amazon's Highly Available Key-value Store*, SOSP 2007 —
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Ongaro & Ousterhout, *In Search of an Understandable Consensus Algorithm*, USENIX ATC 2014 —
  https://raft.github.io/
- Kleppmann, *How to do distributed locking* (fencing tokens) —
  https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html
- CockroachDB, *Architecture: Replication Layer* —
  https://www.cockroachlabs.com/docs/stable/architecture/replication-layer
