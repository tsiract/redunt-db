# ADR-007: Partitioning

## Status

**Provisional** (matches the canonical overview, `reduntdb-overview.md` §3 / ADR index).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-007 |
| Title | Partitioning — fixed virtual partitions + stable hashing + epochs; per-partition Raft |
| Status | Provisional |
| Date | YYYY-MM-DD (placeholder) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Distributed Systems Engineer; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-002 (record identifiers), ADR-005 (transactions), ADR-006 (projections), ADR-008 (concurrency) |
| Supersedes | — |

## Context / Problem

ReduntDB must scale horizontally from the architectural foundation. The central hazard is
conflating four separate concepts — **identity, routing, ownership, and location** — the single
most common source of irreversible distributed-design mistakes. If a record's ID encodes its
node, or if routing uses `hash(key) % node_count`, then adding or removing a node remaps nearly
the entire dataset and breaks clients and indexes (`PLAN.md` §8, §13 Q26–Q32).

```
record -> partition key -> virtual partition -> owning node -> physical storage
Record ID          -> globally unique, permanent identity       (UUIDv7, ADR-002)
Partition Key      -> maps to a logical virtual partition        (ADR-007)
Partition Map      -> maps virtual partitions to physical nodes  (ADR-007)
Physical Location  -> disk / shard / replica                     (ADR-001, ADR-008)
```

## Decision

1. **Identity ≠ routing ≠ location.** Record ID (UUIDv7) is global and permanent; a partition
   key maps to a **logical virtual partition (VP)**; a **partition map** maps VPs to physical
   nodes; physical location is disk/shard/replica. **Moving a record never changes its ID.**
2. **Virtual partitions:** a fixed count (**candidate 4096**), **independent of node count**,
   created at schema time. Adding/removing a node reassigns **whole VPs**, moving the minimum
   necessary data (~`1/(N+1)`).
3. **Stable/bounded hashing** for VP routing — **never** `hash(key) % node_count`.
4. **Node-count-independent partition map** (control-plane owned, versioned, epoch-stamped).
5. **Ownership epochs + fencing tokens** guard against split-brain during migration.
6. **Colocation** of related records by a shared logical partition key.
7. **Bucketing** to split large tenants / oversized parents across VPs.
8. **Per-partition Raft groups (RF=3)** for replication — no single global consensus group;
   control plane and data plane are separated.

### Why not modulo — movement on N → N+1 (4096 VPs)

| N → N+1 | Modulo (`hash % N`) | Consistent hashing | Rendezvous (HRW) |
|---------|---------------------|--------------------|------------------|
| 3 → 4 | ~75% | ~25% | ~25% |
| 4 → 5 | ~80% | ~20% | ~20% |
| 8 → 9 | ~89% | ~11% | ~11% |
| 16 → 17 | ~94% | ~6.25% | ~5.9% |

Modulo degenerates toward moving *everything*; stable hashing moves only ~`1/(N+1)`, and all
movement is **quantized to whole VPs** (one VP ≈ 0.024% of a 4096-VP dataset).

```
Rebalance (rendezvous, 4 -> 5 nodes over 4096 VPs)
  BEFORE: A 1024 | B 1024 | C 1024 | D 1024
  Add E:  ~819 VPs re-pick E as argmax; sourced evenly (~205 from each of A..D)
  AFTER:  A ~819  | B ~819  | C ~819  | D ~819  | E ~819 (new)
  Moved:  ~819 VPs (~20%) — bounded, quantized
```

## Candidate Approaches Considered

| Dimension | Candidates | Chosen |
|-----------|-----------|--------|
| VP count | (a) partitions track node count; (b) fixed VP count (candidate 4096) independent of nodes | **(b)** |
| Placement | (a) modulo; (b) consistent hashing; (c) rendezvous/HRW; (d) explicit map | **(c)** + explicit map for routing |
| Big keys/tenants | (a) accept hotspot; (b) cap children; (c) bucket across VPs | **(c)** |
| Default key | (a) tenant-mandatory; (b) general key; tenant is one option | **(b)** |
| Replication | (a) single global consensus; (b) per-partition Raft groups; (c) async primary/backup | **(b)**, RF=3 |

### Per-partition replication (`PLAN.md` §8.5)

| Aspect | Decision |
|--------|----------|
| Granularity | one Raft group **per virtual partition** |
| Replication factor | **RF = 3** |
| Writes | go through the partition's **leader** |
| Acks | **quorum** (majority of 3 = 2) before commit is acknowledged |
| Log | the data plane's **WAL** is the replication log |
| Follower reads | supported, with lease/fence discipline to avoid stale reads |
| Snapshot transfer | used for new/recovering replicas |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| **Fixed VPs (b)** | Node-count independence; bounded, quantized movement; stable map | Fixed granularity; per-VP metadata/Raft-group overhead; 4096 is a candidate, not proven |
| **Rendezvous/HRW (c)** | Exact `1/(N+1)` expected movement, no ring state, simple determinism | O(N) per lookup; spread variance at small N; the map must still be stored/streamed |
| **Bucketing (c)** | Bounds per-VP size; spreads load; preserves queryability via fan-out | Reads must fan out and merge; bucket count is a tuning knob |
| **Per-partition Raft (b)** | Scales with partitions; failures localized; standard and proven | Many small groups; leader distribution; snapshot cost; quorum acks add a network RTT |
| Modulo (a, placement) | Trivial | Remaps nearly all data on membership change — **unusable** |
| Tenant-mandatory (a, key) | Simple colocation of a tenant | A large tenant becomes a structural hotspot — rejected |

## Performance Implications

- Routing is O(1) with a cached, epoch-tagged partition map; refresh only on a newer epoch.
- Rebalancing moves minimal data (~one shard's worth when adding a node); cost is bounded by VP
  size.
- Quorum acks (majority of 3 = 2) add one network round trip on the write path; follower reads
  reduce leader load.
- Colocation keeps maintenance and transactions local (fewer cross-partition operations);
  bucketing trades write spread for read-side multi-bucket fan-out.
- No throughput numbers are claimed; they are a Phase 0 §12 benchmark deliverable.

## Operational Implications

- The **control plane** (cluster metadata, membership, ownership, placement, rebalancing,
  topology epochs) is separated from the **data plane** (reads, writes, WAL, MVCC, indexes,
  replication traffic); ordinary writes never touch the control plane.
- **Fencing:** the `ownership_epoch` is durably bumped in the control plane **before** the new
  owner is activated; a write carrying an epoch `<=` the last committed epoch is **rejected**.
- Adding/removing nodes is a routine, bounded, observable routing event — no client-visible key
  churn.
- Phase 0 provides per-VP load/stat metrics and a **manual/monitored** split path; automatic
  hotspot detection and live VP splitting are roadmap items (Exp.7).

## Recommendation and Rationale

Adopt **fixed 4096 virtual partitions + rendezvous/HRW placement with an epoch-stamped explicit
partition map + ownership epochs/fencing tokens**; **colocate** related records by a shared
logical key; **bucket** oversized parents/tenants across VPs; replicate with **per-partition
Raft (RF=3)**, quorum writes, and follower reads. Rationale: this satisfies the canonical
ADR-007, decouples routing from node count (the explicit correction over ScyllaDB's
node-coupled token ring), minimizes migration movement, and keeps cluster coordination off the
hot path (ADR-008). Accepted trade-offs: an indirection (partition map) and a routing layer,
per-VP overhead, and a fan-out-capable query path required by bucketing.

## Confidence Level

**High** for identity/routing/location separation, the fixed-VP + stable-hash + epoch model,
fencing, colocation, bucketing, and per-partition Raft (concept). **Medium** for the exact VP
count (4096 is a candidate balancing granularity against per-VP overhead) and **Medium-High**
for rendezvous as the default placement function. Grounded in Dynamo (consistent hashing),
rendezvous/HRW hashing, Raft, and the Kleppmann fencing-token pattern; ScyllaDB tablets and
CockroachDB range leases are precedents. The full Raft protocol is deferred to
`replication.md`.

## Evidence and References

- `docs/plans/architecture/partitioning.md` and `docs/plans/architecture/distributed-architecture.md` — the
  decision-support docs for this ADR.
- `docs/plans/architecture/reduntdb-overview.md` §3.5 (ADR-007) — canonical decision.
- `docs/inspirations/scylladb.md` §7 (token ring/vnodes/tablets) — the ancestor model ReduntDB
  corrects by decoupling distribution from node count.
- Movement percentages in the tables are **structural expectations, validated by the Exp.7
  virtual-partition simulator**, not measurements to be quoted as fact.

## Finality and Revisit Triggers

**Provisional (Phase 0).** One sub-decision is **Final (Phase 1)**: separate identity, routing,
and location (a record's ID never changes on migration). Revisit when any of:

- Exp.7 simulator results on placement and movement change the design.
- Evidence that 4096 VPs is insufficient for target cluster sizes (raise the count).
- Measured rendezvous spread variance at small N triggers a switch to consistent hashing.
- Readiness to specify the full replication protocol in `replication.md`.
- No benchmark may be quoted as fact until reproduced per `docs/plans/benchmarks/*`.

## Consequences

**Positive:** identity is permanent and portable; rebalances are routine routing events;
movement is minimal and quantized; colocation enables local transactions/projection
maintenance; hotspots are mitigated by bucketing; scaling happens per partition rather than via
a global bottleneck.

**Negative:** an indirection (partition map) and a routing layer to maintain; per-VP metadata
and Raft-group overhead; bucketing forces a fan-out-capable query path; automatic hotspot
splitting remains unbuilt; distributed transactions remain deferred (ADR-005).

## References

- ReduntDB `docs/plans/architecture/reduntdb-overview.md` §3.5 (ADR-007, canonical).
- ReduntDB `docs/plans/architecture/partitioning.md`; `docs/plans/architecture/distributed-architecture.md`;
  `docs/inspirations/scylladb.md`; `docs/inspirations/cockroachdb.md`.
- DeCandia, G. et al. *Dynamo: Amazon's Highly Available Key-value Store.* SOSP 2007.
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Thaler, D., Ravishankar, C. *Using Name-Based Mappings to Increase Hit Rates* (rendezvous/HRW).
  IEEE/ACM ToN 1998. https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- Karger, D. et al. *Consistent Hashing and Random Trees.* STOC 1997.
  https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm.* USENIX ATC 2014.
  https://raft.github.io/
- Kleppmann, M. *How to do distributed locking* (fencing tokens), 2016.
  https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html
