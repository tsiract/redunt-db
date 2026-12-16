# ReduntDB Partitioning (ADR-007)

> Scope: Phase 0 architecture specification for **partitioning** — how records map to
> logical partitions, how those partitions map to nodes, which partitioning strategies exist,
> how placement algorithms are chosen and compared, and how colocation/bucketing avoid
> hotspots. Must stay consistent with [`reduntdb-overview.md`](./reduntdb-overview.md)
> (ADR-001..008); where it disagrees, the overview wins.
>
> Primary inputs: `PLAN.md` §8.2–§8.4, §13 (Q26, Q31, Q32); ADR-007. Companion doc:
> [`distributed-architecture.md`](./distributed-architecture.md). Validated by Experiment 7
> (virtual-partition simulator).
>
> Status: Phase 0 — documentation. **Provisional** unless a sub-decision is marked *Final*.

---

## 1. What a partition is

**Fact.** In ReduntDB a **partition** is a *logical* container — a bounded, independently
owned and replicated set of records addressed by a **partition key**. It is **not** a
physical node. The chain is:

```
record -> partition key -> virtual partition -> owning node -> physical storage
```

The partition is the unit of **placement**, **ownership**, and **replication** (per-partition
Raft group, ADR-007 §5). Record identity (UUIDv7) is independent of all of the above
(ADR-002).

---

## 2. Partitioning strategies (`PLAN.md` §8.3)

| Strategy | Key | Strengths | Weaknesses | Good for |
|----------|-----|-----------|------------|----------|
| **Hash** | `hash(k)` | uniform spread; no hotspots from key order | destroys range locality | high-cardinality equality workloads |
| **Range** | ordered `k` | efficient range scans; ordered locality | hotspots on monotonic/sequential keys | time-series, ordered scans |
| **Composite** | `hash(prefix) + range(rest)` | spread + per-group ordering | two-level reasoning; skew if prefix low-cardinality | "shard by tenant, sort by time" |
| **Tenant-aware** | `tenant_id (+ bucket)` | colocation of a tenant's data | large tenant = hotspot | multi-tenant SaaS |
| **Time-based** | `time bucket` | naturally prunable/archive-able | recent buckets are hot; old ones idle | append-only / event logs |
| **Bucketed** | `k + bucket(...)` | splits a hot/large key across VPs | requires query fan-out over buckets | large tenants, huge parent rows |

**Fact.** ReduntDB must **not force** tenant partitioning. A general partition key is the
default; tenant-aware partitioning is one option among others (`PLAN.md` §8.3). A very large
tenant is explicitly recognized as a **hotspot** risk.

**Recommendation.** Default to **hash** partitioning on a chosen logical key, offer **range**
and **composite** variants per table, and provide **bucketing** as the mechanism for
splitting oversized keys (§5.2).

---

## 3. Virtual partitions: count and independence

**Recommendation (implements `PLAN.md` §8.2).** Use a **fixed count of virtual partitions**
(candidate **4096**), created once, **independent of node count**.

```
Virtual Partitions: 4096   (fixed)
Node A: VP 0    - 1023
Node B: VP 1024 - 2047
Node C: VP 2048 - 3071
Node D: VP 3072 - 4095
```

(Illustrative: with a stable-hash placement the VPs are **interleaved** across nodes, not
contiguous — see §4.)

### 3.1 Why the count is independent of node count

- **Fact.** If the number of partitions tracked the number of nodes, every membership change
  would require re-splitting the logical keyspace — expensive and error-prone.
- **Fact.** With a fixed VP count, add/remove node = **reassign whole VPs**, moving the
  minimum necessary data (`reduntdb-overview.md` §3.5).
- **Trade-off.** Larger VP count → finer rebalancing granularity, but more per-VP overhead
  (map entries, Raft groups, metadata). 4096 is a candidate balancing both.

| VP count | VPs per 16 nodes | Movement granularity | Per-VP overhead |
|----------|------------------|----------------------|-----------------|
| 256 | 16 | 1/256 ≈ 0.39% | low |
| 1024 | 64 | ~0.10% | low-medium |
| **4096 (candidate)** | **256** | **~0.024%** | **medium** |
| 16384 | 1024 | ~0.006% | high (map + groups) |

**Assumption.** 4096 is sufficient granularity for Phase 0 target clusters (single to low
tens of nodes). To be validated by Experiment 7 and revisited if cluster sizes grow.

---

## 4. Placement algorithms (`PLAN.md` §8.2, Q27)

The placement algorithm answers: **given a VP id and the current member set, which node owns
it?** It must be deterministic, require no global lock on the read path, and minimize
movement when membership changes.

### 4.1 Candidates

| Algorithm | How it works | Movement on N→N+1 | Pros | Cons |
|-----------|--------------|-------------------|------|------|
| **Modulo** | `node[hash(vp) % N]` | ~`N/(N+1)` (≈ all) | trivial | **unusable** — remaps nearly everything |
| **Consistent hashing** | hash VPs + nodes onto a ring; VPs own the next node clockwise; node replicated as `R` vnodes | ~`1/(N+1)` ± variance | proven (Dynamo); tunable by vnode count | variance with few vnodes; needs tuning |
| **Rendezvous / HRW** | owner = `argmax_i hash(vp, node_i)` | exactly `1/(N+1)` expected | no ring state; minimal coupling; equal-ish spread | O(N) per lookup; less common |
| **Explicit map** | operator-specified `vp -> node` | operator-controlled (can be 0) | full control; deterministic; orderable | needs coordination + storage of the map; doesn't scale alone |

### 4.2 Movement comparison

Conceptual expectation for moving from `N` to `N+1` nodes over **4096 VPs**:

| N → N+1 | Modulo (`hash % N`) | Consistent hashing | Rendezvous (HRW) | VPs moved (rendezvous) |
|---------|---------------------|--------------------|------------------|------------------------|
| 3 → 4 | ~75% | ~25% | ~25% | ~1024 |
| 4 → 5 | ~80% | ~20% | ~20% | ~819 |
| 8 → 9 | ~89% | ~11% | ~11% | ~455 |
| 16 → 17 | ~94% | ~6.25% | ~5.9% | ~241 |

**Fact.** Modulo degenerates toward moving *everything*; both consistent hashing and
rendezvous move only ~`1/(N+1)`. All movement is **quantized to whole VPs** (e.g. one VP =
~0.024% of a 4096-VP dataset), which bounds the cost of a single migration step.

### 4.3 Worked rebalance (rendezvous, 4 → 5 nodes)

```
BEFORE (4 nodes, 1024 VPs each)
  Node A: 1024 VPs
  Node B: 1024 VPs
  Node C: 1024 VPs
  Node D: 1024 VPs

Add Node E. Rendezvous re-evaluates each VP's owner.
  ~4096/5 = ~819 VPs now pick E as argmax.
  Those VPs are ~205 taken from each of A,B,C,D.

AFTER (5 nodes)
  Node A: ~819 VPs     Node D: ~819 VPs
  Node B: ~819 VPs     Node E: ~819 VPs   <- new
  Node C: ~819 VPs

  Moved: ~819 VPs (~20%), sourced evenly from the existing four.
```

**Recommendation.** Use **rendezvous (HRW)** as the default placement function (no ring
state, exact `1/(N+1)` movement, simple to reason about) with the **explicit partition map**
as the authoritative, epoch-stamped record of the resulting `vp -> node` assignment for
routing (`distributed-architecture.md` §3). Consistent hashing is the fallback if O(N)
lookups or spread variance matter.

---

## 5. Partition map structure and epoch ownership

### 5.1 Structure

| Field | Meaning |
|-------|---------|
| `vp_id` | virtual partition id (0..4095) |
| `owner_node` | current owning node id |
| `ownership_epoch` | monotonic counter, bumped on every owner change |
| `replica_set` | nodes hosting replicas of this VP (RF=3) |
| `state` | `active` / `migrating` / `retiring` |
| `topology_epoch` | topology version this entry was computed under |

```
Partition Map (a versioned, control-plane-owned structure)
+--------+-------------+------------------+-------------------+--------+
| vp_id  | owner_node  | ownership_epoch  | replica_set       | state  |
+--------+-------------+------------------+-------------------+--------+
| 0      | A           | 7                | {A, C, D}         | active |
| 1      | C           | 3                | {C, A, B}         | active |
| 2      | E           | 1                | {E, A, C}         | migrating
| ...    | ...         | ...              | ...               | ...    |
+--------+-------------+------------------+-------------------+--------+
```

### 5.2 Epoch ownership

**Fact.** The `ownership_epoch` is the **fencing token** that prevents split-brain: a stale
owner presenting an epoch `<=` the committed one is rejected (`distributed-architecture.md`
§4.2). Routers cache the map with its `topology_epoch` and refresh on observing a newer one.

---

## 6. Colocation and bucketing

### 6.1 Colocation (`PLAN.md` §8.4)

**Recommendation.** Related records share a logical partition key so they are colocated in
the same VP (same owner), enabling local transactions and local projection maintenance.

```
logical key = order_id
  orders      (order_id) -> VP 1234
  order_items (order_id) -> VP 1234     colocated
  order_flat  (order_id) -> VP 1234     colocated (ADR-006 §11)
```

Benefits: fewer cross-partition ops, local MVCC maintenance, colocated projection updates.

### 6.2 Bucketing large keys and tenants

**Fact.** Colocation creates a hazard: putting *all* children of one parent in one VP means
one huge parent can create an **unbounded hotspot** (`PLAN.md` §8.4).

**Recommendation (bucketing).** Split a large key across `B` buckets:

```
order_id=42, items=5,000,000  (unbounded -> TOO LARGE for one VP)
  split by bucket(order_item_id) % B  with B = 8

  bucket 0 -> VP 1234
  bucket 1 -> VP 2001
  ...
  bucket 7 -> VP 3902
```

Reads of a parent's children then **fan out over the buckets** and merge — so bucketing must
be paired with a query path that handles multi-bucket retrieval (the query-backed field in
ADR-006 §3D is the natural consumer). Apply the same idea to a single oversized **tenant**:
`tenant_id + bucket(...)` spreads it across VPs.

### 6.3 Avoiding oversized unbounded partitions

| Hazard | Cause | Mitigation |
|--------|-------|------------|
| One order with millions of items | naive colocation on `order_id` | bucket children (`order_id + bucket`), keep parent→children query-backed |
| One huge tenant | tenant-mandatory partitioning | tenant-aware + bucketing; do not force tenant key |
| Time-series tail hotspot | range/time partitioning appends | composite `hash(prefix)+range(time)` |
| Sequential-key hotspot | range on monotonic id | hash the leading component |

**Fact.** "A single order with millions of items must not force every item into one unbounded
physical hotspot" (`PLAN.md` §8.4).

### 6.4 Hotspot detection and splitting (roadmap)

**Recommendation (provisional).** Add per-VP load/stat metrics and a monitored, manual split
path in Phase 0; **automatic** hotspot detection and live VP splitting are roadmap items
depending on Experiment 7. `PLAN.md` §13 Q32 is explicitly deferred, not resolved.

---

## 7. Decision records

### DR-007.6 — Fixed virtual partition count independent of nodes
- **Problem.** Membership changes must not require re-splitting the logical keyspace.
- **Candidates.** (a) partitions per node; (b) fixed VP count (candidate 4096).
- **Advantages (b).** Node-count independence; bounded, quantized movement; stable map.
- **Disadvantages (b).** Fixed granularity; per-VP metadata/groups overhead.
- **Performance implications.** Routing O(1); rebalance cost bounded by VP size.
- **Operational implications.** Add/remove node is routine (`PLAN.md` §8.2).
- **Recommendation.** Adopt (b), 4096 candidate. **Confidence.** High / Medium (exact count).
  **Status.** Provisional.

### DR-007.7 — Placement algorithm: rendezvous (HRW) default
- **Problem.** Placement must minimize movement and avoid global lock on reads.
- **Candidates.** (a) modulo; (b) consistent hashing; (c) rendezvous/HRW; (d) explicit map.
- **Advantages (c).** Exact `1/(N+1)` movement, no ring state, simple determinism.
- **Disadvantages (c).** O(N) per lookup; spread variance at small N.
- **Performance implications.** Lookup cost negligible vs. ring maintenance avoided.
- **Operational implications.** Map entries still stored/streamed (authoritative routing).
- **Recommendation.** Adopt (c) with explicit map for routing. **Confidence.** Medium-High.
  **Status.** Provisional.

### DR-007.8 — Bucketing to bound large keys/tenants
- **Problem.** Colocation can create unbounded hotspots ("one order, millions of items").
- **Candidates.** (a) accept hotspot; (b) cap children (drop/reject); (c) bucket across VPs.
- **Advantages (c).** Bounds per-VP size; spreads load; preserves queryability via fan-out.
- **Disadvantages (c).** Query must fan out and merge; bucket count is a tuning knob.
- **Performance implications.** Writes spread; reads incur multi-bucket fan-out.
- **Operational implications.** Requires a fan-out-capable query path (query-backed fields).
- **Recommendation.** Adopt (c). **Confidence.** High. **Status.** Provisional.

### DR-007.9 — Do not force tenant partitioning
- **Problem.** Tenant-mandatory partitioning makes a large tenant a hotspot and constrains
  unrelated workloads.
- **Candidates.** (a) tenant-mandatory; (b) tenant as one option + bucketing.
- **Advantages (b).** General default; large tenants handled via bucketing.
- **Disadvantages (b).** Applications must choose a sensible key.
- **Performance implications.** Avoids structural hotspots from forced keys.
- **Operational implications.** Requires guidance + hotspot tooling (roadmap).
- **Recommendation.** Adopt (b). **Confidence.** High. **Status.** Provisional.

---

## 8. Facts, assumptions, recommendations

- **Facts.** Partitions are logical; VP count is independent of node count; `hash % N_count`
  is disallowed; movement is quantized to whole VPs; tenant partitioning is not forced; a
  large tenant or a parent with millions of children is a recognized hotspot risk.
- **Assumptions.** 4096 VPs suffices for target clusters; rendezvous spread variance is
  acceptable; Experiment 7 simulates placement and measures movement.
- **Recommendations.** Fixed 4096 VPs; rendezvous/HRW default with an epoch-stamped explicit
  map; colocation by default; bucketing for oversized keys/tenants; manual hotspot split in
  Phase 0, automatic splitting on the roadmap.

## References

- `PLAN.md` §8.2–§8.4, §13 (Q26, Q31, Q32).
- [`reduntdb-overview.md`](./reduntdb-overview.md) — ADR-002, ADR-007.
- [`distributed-architecture.md`](./distributed-architecture.md) — planes, epochs, replication.
- DeCandia et al., *Dynamo: Amazon's Highly Available Key-value Store*, SOSP 2007 (consistent
  hashing) — https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Thaler & Ravishankar, *Using Name-Based Mappings to Increase Hit Rates* (rendezvous/HRW
  hashing), IEEE/ACM ToN 1998 — https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- Karger et al., *Consistent Hashing and Random Trees*, STOC 1997 —
  https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- ScyllaDB, *Tablets: Rethinking Data Distribution* (vnodes → tablets) —
  https://www.scylladb.com/2023/02/21/tablets-rethinking-data-distribution-in-scylladb/
