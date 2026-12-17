# ReduntDB — Experiment 7: Partitioning (Virtual-Partition Simulator)

> **Experiment number:** 7 (of 8) · **Status: Planned — not yet implemented** · **Phase 0**
> **Tracking:** `PLAN.md` §11 Experiment 7, §8.2–§8.4, §13 (Q26, Q31, Q32); ADR-007;
> `docs/plans/architecture/partitioning.md`, `docs/plans/architecture/distributed-architecture.md`.
> **Note:** No Rust prototype exists yet. Every number below is a *design target* or a
> *planned measurement* — never a result. Fabricated results are prohibited (`PLAN.md` §12.3, §14).

## 1. Objective

Build a **local virtual-partition simulator** (no real nodes, no replication) that models stable
hashing, virtual partition IDs, a partition map, logical-to-physical placement, partition
ownership epochs, simulated node membership, and partition migration — and measure **how many
records must move** when nodes are added or removed, under different placement algorithms
(modulo vs. consistent hashing vs. rendezvous/HRW).

## 2. Hypothesis and architectural risk

**Hypothesis (to test):** routing that uses `hash(key) % node_count` remaps nearly the entire
dataset on any membership change, whereas a fixed virtual-partition count with a stable-hash
placement (rendezvous/HRW or consistent hashing) moves only about `1/(N+1)` of the data — quantised
to whole virtual partitions — while remaining deterministic, unlock-free on the read path, and
fenceable by ownership epochs.

**Architectural risks this experiment validates:**

| # | Risk | Source of doubt |
|---|------|-----------------|
| R1 | Modulo routing is unusable because it remaps ~`N/(N+1)` of the data | ADR-007; `partitioning.md` §4.1 |
| R2 | A fixed virtual-partition count (candidate 4096) may be too coarse for target clusters | `partitioning.md` §3.1 |
| R3 | Rendezvous/HRW may exhibit unacceptable load imbalance or spread variance at small N | `partitioning.md` §4.3 |
| R4 | Ownership epochs may fail to fence a stale owner during migration (split-brain) | `partitioning.md` §5.2; `distributed-architecture.md` §4.2 |
| R5 | Movement quantised to whole VPs may be uneven (a moved VP carries a variable record count) | `partitioning.md` §6.2 |

## 3. Features to implement (`PLAN.md` §11 Exp.7)

| # | Feature | Notes |
|---|---------|-------|
| 1 | Stable hashing | Deterministic key/VP → owner without `hash % N` (ADR-007) |
| 2 | Virtual partition IDs | Fixed count (candidate 4096), independent of node count |
| 3 | Partition maps | A versioned `vp → node` table (the authoritative routing record) |
| 4 | Logical-to-physical placement | Record → partition key → VP → owning node → storage |
| 5 | Partition ownership epochs | Monotonic counter bumped on every owner change (fencing token) |
| 6 | Simulated node membership | Add/remove nodes; recompute placement |
| 7 | Partition migration | Model VP reassignment as a stateful transition (`migrating` → `active`) |

This is a **local simulator only**: no production distributed replication, no real data movement
(`PLAN.md` §11 Exp.7). Each VP is assigned a synthetic record count so that "VPs moved" can be
expressed as "records moved".

## 4. Test / scenario procedure

The simulator is described here in prose; no pseudocode is used.

1. Create a fixed set of virtual partition IDs independent of node count (candidates
   256 / 1024 / **4096** / 16384).
2. Assign each VP a synthetic record count drawn from a **uniform** distribution and a **skewed**
   (Zipf-like) distribution, so movement can be reported in whole records, not only in VPs.
3. Implement three placement algorithms as **described behaviours over a membership set**: modulo
   (owner index is the VP hash reduced modulo the node count); consistent hashing (VPs and nodes are
   hashed onto a ring, each VP is owned by the next node clockwise, and each node is represented by
   a configurable number of virtual nodes to spread load); and rendezvous/HRW (the owner is the node
   that maximises a hash of the VP together with the node identity).
4. Choose a starting membership of N nodes; compute each algorithm's `vp → node` map and record it
   as the baseline.
5. **Add one node** (N → N+1); recompute each map; count VPs whose owner changed and sum the record
   counts they carry → records moved.
6. **Remove one node** (N → N−1); recompute; count VPs and records that must move.
7. Sweep N over a range (e.g. 3, 4, 5, 8, 16, …) for both add and remove, for each algorithm, and
   for each VP count in step 1.
8. For consistent hashing, sweep the virtual-node count to observe how it affects imbalance and
   movement.
9. Model the migration lifecycle: a moved VP transitions `active → migrating → active` under a new
   ownership epoch; verify that a simulated stale owner (presenting an older epoch) is **fenced**
   and cannot accept writes (R4).
10. Record per-node load balance (max/mean, min/mean, standard deviation) for each algorithm.
11. Record how movement changes when a node **fails** (disappears) versus a planned removal.
12. Record raw results under `docs/plans/benchmarks/`; do not summarize away the configuration.

## 5. What will be measured

- **Fraction of VPs moved** and **fraction of records moved** on each add/remove.
- **Absolute record count moved** per membership change (uniform and skewed distributions).
- Movement vs. N — expected to track ~`1/(N+1)` for rendezvous and consistent hashing, and
  ~`N/(N+1)` for modulo (R1).
- Per-node **load imbalance** (max/min, stddev) under each algorithm (R3).
- Effect of virtual-node count on consistent-hashing imbalance and movement.
- Effect of **VP count** on movement granularity and per-VP overhead (R2).
- Epoch correctness: does the ownership epoch fence a stale owner? (R4).
- Movement **variance** caused by uneven per-VP record counts (R5).

## 6. Datasets and scale targets

| Dimension | Values | Purpose |
|-----------|--------|---------|
| Virtual partition count | 256 / 1024 / **4096** / 16384 | granularity vs. per-VP overhead (R2) |
| Node count N | 3, 4, 5, 8, 16, … | movement vs. N |
| Records per VP | uniform and Zipf-like | movement expressed in records (R5) |
| Total records modelled | 1,000,000 and 10,000,000 | scale targets for movement totals |

Synthetic, uniformly generated membership and record counts; the distribution is chosen to expose
both typical and worst-case movement. Do not extrapolate from a single VP-count configuration
(`PLAN.md` §12.2).

## 7. Comparison baselines

- **Modulo** (`hash(key) % node_count`) — the **disallowed** algorithm, used as the worst-case
  movement reference (R1).
- **Consistent hashing** and **rendezvous/HRW** — compared against each other for movement,
  imbalance, and lookup cost (R3).
- **Explicit operator map** — the "full control" reference (movement can be zero by decision),
  which does not scale alone (`partitioning.md` §4.1).
- **Fairness rules:** identical VP counts, node sets, record distributions, and add/remove
  sequences across all algorithms.

## 8. Method and tooling

- **Harness:** a deterministic in-process simulator (no networking, no storage); fixed seeds so
  every movement result is reproducible.
- **Correctness:** property tests asserting that placement is deterministic, that epochs never
  regress, and that a fenced stale owner is rejected; unit + integration tests per `PLAN.md` §16.
- **Instrumentation:** counters for VPs/records moved, per-node load, and epoch transitions;
  raw dumps retained for the benchmark report.
- **Reporting:** record the algorithm, VP count, node set, add/remove sequence, seed, hardware,
  OS, and Rust version alongside results (`PLAN.md` §12.1).
- Nothing here is executed by this document — it describes *how* it will be run.

## 9. Expected outcomes and falsification

- **Expected (to be confirmed):** modulo moves ~`N/(N+1)` of the data; consistent hashing and
  rendezvous move ~`1/(N+1)`; rendezvous needs no ring state but pays an O(N) lookup; imbalance is
  acceptable at a reasonable VP count and virtual-node count; epochs reliably fence stale owners.
- **What would falsify the hypothesis:**
  - The chosen stable algorithm moves materially more than ~`1/(N+1)` of the data (R1).
  - Load imbalance is severe enough to create hotspots at a sensible VP count (R3).
  - Ownership epochs fail to fence a stale owner (R4) — a correctness failure, not a tuning issue.
  - The 4096 candidate is demonstrably too coarse/too fine for target clusters (R2).
- A negative result is valuable (`PLAN.md` §19) and would feed an ADR-007 revision.

## 10. Risks and limitations of the prototype

- **Local simulation only.** No real data movement, no network, no replication, no failure
  detection, no concurrency — transfer time, serialisation, and bandwidth are **not** measured.
- **Synthetic record counts.** Movement counts are derived from assigned per-VP sizes; real data
  size skew may differ.
- **No Raft.** Replica placement and per-partition consensus are out of scope (Experiment 8).
- **Hotspot splitting is deferred.** Automatic hotspot detection and live VP splitting are roadmap
  items; this experiment only reports imbalance (`PLAN.md` §13 Q32; `partitioning.md` §6.4).
- Results are not extrapolated to large production clusters (`PLAN.md` §12.2).

## 11. Results

> **No fabricated results.** All values are `pending — prototype not yet implemented`.

| Metric | Value | Status |
|--------|-------|--------|
| VPs moved, add node (modulo) | pending | pending — prototype not yet implemented |
| VPs moved, add node (consistent hashing) | pending | pending — prototype not yet implemented |
| VPs moved, add node (rendezvous/HRW) | pending | pending — prototype not yet implemented |
| Records moved, add node (per algorithm) | pending | pending — prototype not yet implemented |
| Records moved, remove node (per algorithm) | pending | pending — prototype not yet implemented |
| Movement vs. N (each algorithm) | pending | pending — prototype not yet implemented |
| Per-node load imbalance (max/min, stddev) | pending | pending — prototype not yet implemented |
| Virtual-node count effect (consistent hashing) | pending | pending — prototype not yet implemented |
| VP-count effect on granularity/overhead | pending | pending — prototype not yet implemented |
| Movement variance from skewed record counts | pending | pending — prototype not yet implemented |
| Epoch fencing correctness | pending | pending — prototype not yet implemented |
| Failure vs. planned-removal movement | pending | pending — prototype not yet implemented |

## References

- `PLAN.md` §8.2–§8.4, §11 Experiment 7, §13 (Q26, Q31, Q32), §14 (constraints), §16 (dev standards).
- `docs/plans/architecture/reduntdb-overview.md` — ADR-007 (partitioning).
- `docs/plans/architecture/partitioning.md` — virtual partitions, placement algorithms, epochs, bucketing.
- `docs/plans/architecture/distributed-architecture.md` — control/data planes, epochs, fencing tokens.
- DeCandia et al. *Dynamo: Amazon's Highly Available Key-value Store*, SOSP 2007 (consistent hashing).
  https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf
- Thaler & Ravishankar. *Using Name-Based Mappings to Increase Hit Rates* (rendezvous/HRW hashing),
  IEEE/ACM ToN 1998. https://www.cs.princeton.edu/courses/archive/fall09/cos518/papers/chash.pdf
- Karger et al. *Consistent Hashing and Random Trees*, STOC 1997.
- ScyllaDB. *Tablets: Rethinking Data Distribution* (vnodes → tablets).
  https://www.scylladb.com/2023/02/21/tablets-rethinking-data-distribution-in-scylladb/
