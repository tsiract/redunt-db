# ReduntDB — Replication

> **Status: Phase 0 — provisional.** This document must remain consistent with the
> canonical decisions in
> [`reduntdb-overview.md`](./reduntdb-overview.md) (ADR-001..008). Where it disagrees,
> the overview wins and the disagreement must be raised as a change request.
>
> Replication implements **ADR-007** (partitioning) at the physical layer and is the
> distributed counterpart of the durability model in **ADR-005** (MVCC + WAL + OCC).
> It is a *design target*, not built. Nothing here is measured until the Phase 0
> Experiment 8 replication prototype and the §12 benchmark suite produce results.

---

## 1. Scope and canonical constraints

**Facts (canonical, from the overview and `PLAN.md` §8.5):**

- Replication is **per-partition Raft groups** with **replication factor 3 (RF=3)**.
- There is **no single global consensus group** for the whole database.
- Consensus is sharded **along with the data**: consensus workload scales with the
  number of partitions, not with cluster size through one group.
- The **control plane** (membership, partition ownership, placement, rebalancing,
  topology epochs) is separated from the **data plane** (reads, writes, WAL, MVCC,
  indexes, replication traffic).
- Phase 0 **must not write a custom Raft**; prefer testing an **established Raft
  implementation** (`PLAN.md` §11 Exp. 8, §14).

**Precedent (validating shape, not a spec):** CockroachDB (per-range Raft + leaseholder
reads), TiKV (many co-located multi-Raft regions with a placement driver), and
YugabyteDB (per-tablet Raft at RF=3, masters/tservers control/data-plane split) all
validate this shape — and all charge round trips for distributed consistency.

---

## 2. Per-partition Raft groups

A **virtual partition** (ADR-007, candidate count 4096) is the unit of replication.
Each partition is an independent Raft group of three replicas placed on three nodes:

```
Virtual partition P (3 replicas)
        N1 [leader]      N2 [follower]      N3 [follower]
         |  Raft log        |  Raft log         |  Raft log
         |  MVCC store      |  MVCC store       |  MVCC store
         |  local indexes   |  local indexes    |  local indexes
         |  replica of P    |  replica of P     |  replica of P
```

- **One node runs many groups.** A single process participates in many partitions
  simultaneously; each group has its own log and state machine. This mirrors
  TiKV/CockroachDB and is what makes consensus horizontally scalable.
- **The partition, not the node, is the failure/recovery/rebalancing unit**, exactly
  as in ADR-007 §8.2 (moving a partition moves whole VPs and the minimum data).
- **Identity ≠ routing ≠ location** is preserved: Raft leadership and replica placement
  change over time, but a record's UUIDv7 identity never changes.

**Recommendation (confidence: high that the shape is right; medium that RF=3 is
optimal for every workload):** RF=3 is the Phase 1 default; the replication factor
should ultimately be a per-partition or per-keyspace policy (3 typical, 5 for
critical data, 1 for ephemeral/derived data), while Phase 1 ships RF=3 only.

---

## 3. Write path — leader-based writes and quorum commit

All writes to a partition go through its Raft **leader**:

```
Client write (record R, partition P led by N1)
        v
[N1 leader] append entry to group P's log (the replicated WAL) + local fsync
        |  AppendEntries -> [N2 follower] append + fsync, ACK
        |               -> [N3 follower] append + fsync, ACK
        v
quorum reached (leader + >=1 follower = 2 of 3) -> advance commit index
        -> apply to MVCC store + indexes -> reply SUCCESS (durable on a quorum)
```

- **WAL shipping == the Raft log.** For a replicated partition the Raft log *is* the
  replicated write-ahead log: `AppendEntries` ships log entries to followers, and
  followers fsync before acknowledging. Durability comes from **quorum + fsync**.
- **Quorum = majority.** For RF=3, a commit needs **2 of 3** acknowledgments. The
  system tolerates one replica loss (or one failure domain loss, see §9) without
  losing committed data or availability.
- **Apply vs commit.** A write is acknowledged once it is **committed** (quorum
  durable). It is **applied** to the MVCC state machine and indexes at/after commit;
  followers apply at their own pace (see follower reads, §4).
- **Open question (§14):** does the per-partition Raft log *replace* the local storage WAL
  (a single log), or sit above redb's own WAL? A single log avoids double-fsync write
  amplification but couples the Raft log format to the storage engine. **Recommendation:
  prototype both; prefer a single log if the substrate exposes a usable log hook.**

---

## 4. Read path — leader reads, leases, and follower reads

Three read modes, ordered from strongest to weakest:

| Mode | Served by | Consistency | Cost |
|------|-----------|-------------|------|
| **Linearizable/leader read** | Raft leader (with a read-index / lease guard) | Strongest; observes all prior commits | Local if leader holds lease; else a heartbeat round |
| **Leader lease read** | Leader holding a time-bounded lease | Linearizable within the lease, no per-read Raft round | Local, no network |
| **Follower read** | Any replica, at a **closed/committed `CommitTs`** | **Bounded-stale** snapshot at that timestamp | Local, but stale by the replication/apply lag |

- **Leaseholder-style local reads** (CockroachDB/TiKV) are the primary lever: the leader
  serves consistent reads locally with no Raft round trip.
- **Follower reads** must be **explicitly requested and timestamp-bounded** — the system
  exposes their staleness (the "never claim freshness you do not have" rule, ADR-006),
  mapping them onto **bounded staleness with reported lag**. Snapshot reads at `CommitTs`
  return all versions with `ts <= CommitTs`, none after (ADR-005).

---

## 5. Snapshot transfer and log compaction

Raft logs cannot grow without bound. Two mechanisms:

1. **Log compaction.** Once an entry is applied by a replica *and* safely committed,
   older entries may be discarded if the state machine can be reconstructed from a
   **snapshot**. The snapshot captures the partition's state at a committed index
   (MVCC store + index state for that partition).
2. **Snapshot transfer (`InstallSnapshot`).** A follower that is too far behind (its
   needed entries were compacted away) receives a **full snapshot** over the wire
   instead of individual log entries. Thereafter it resumes incremental log replay.

```
Follower too far behind (needed entries were compacted away):
  leader --InstallSnapshot(chunks)--> follower   (streamed to staging, atomic swap)
  leader --AppendEntries(tail)-----> follower    (resume incremental catch-up)
```

- Snapshot transfer is **expensive** (bytes, disk, reduced follower capacity); a large
  partition's snapshot can be hundreds of MiB (CockroachDB's ~512 MiB range target is a
  useful order-of-magnitude reference).
- **Recommendation:** reuse the storage substrate's snapshot capability (redb exposes
  consistent snapshots) rather than a slow logical dump; the snapshot format must be
  **state-machine-defined and versioned** so a restored replica rebuilds exactly the
  committed MVCC + index state.

---

## 6. Failure detection

**Facts:**

- Standard Raft: the leader sends periodic **heartbeats** (`AppendEntries` with no new
  entries); a follower receiving none within its **election timeout** becomes a candidate.
- **Timeout tuning is a trade-off:** too short → spurious elections under load/GC pauses;
  too long → slow failover; randomized timeouts reduce split votes. ReduntDB may add a
  control-plane liveness signal for placement bookkeeping, but the **authority for leader
  election stays in the Raft group**, not the control plane.

**Recommendation (confidence: high):** use Raft's own failure detector for leadership;
use the control plane only for *placement/bookkeeping* (marking a node suspect for
rebalancing), never to override a group's election.

---

## 7. Leader election

**Facts (Raft):**

- On election timeout a follower becomes a **candidate**, increments its **term**,
  requests votes, and wins with a **majority**; a voter grants a vote only if the
  candidate's log is **at least as up-to-date** (this guarantees leader-append-only
  safety). A leader discovering a higher term steps down.
- **Pre-vote (optional):** a candidate first checks whether it *could* win before bumping
  the term, reducing disruption from a recovered node. **Recommendation: enable pre-vote**
  if the chosen library offers it.

Election pauses writes to the affected partition only; other partitions keep serving —
the direct benefit of **no global consensus group** (partition P's election never stalls Q).

---

## 8. Replica recovery

When a replica restarts (planned or after crash) or a new replica is added:

1. **Rejoin** the group; the leader locates the follower's last committed log index.
2. If the needed entries are **retained** → **incremental catch-up** via
   `AppendEntries`.
3. If they were **compacted away** → **snapshot transfer** (§5), then incremental catch-up.
4. The replica reaches the leader's commit index, then serves per its role (follower
   reads, or becomes electable).

**Interaction with local crash recovery.** A replica's *local* recovery (WAL replay,
torn-tail handling, index reconciliation) is defined in
[`recovery.md`](./recovery.md). Replication recovery and local recovery compose: the
local WAL gives the replica its last applied state; Raft catches it up to the group's
committed state.

---

## 9. Topology-aware placement

Replica placement is a **control-plane** decision (ADR-007 §3.5), not a per-write
decision.

- **Failure-domain spread:** the three replicas of a partition should be placed in
  distinct **failure domains** (rack, host, or availability zone) so a single domain
  failure cannot take a quorum. RF=3 across 3 domains tolerates one domain loss.
- **Locality and balance:** the leader should be near write traffic (lease transfer moves
  read load, as in CockroachDB), while placement also balances partition count / data size
  / write load — a **constraint-satisfaction + balancing** problem for the control plane.
- **Topology epochs / fencing tokens** (ADR-007) guard against split-brain during
  migration: a replica or owner acting under a stale epoch is fenced.

```
        Zone A            Zone B            Zone C
       [ N1 leader ] ---- [ N2 follower ] ---- [ N3 follower ]   (group P)
       [ N4 ]             [ N5 leader ]        [ N6 follower ]    (group Q)
        each group's replicas spread across all three zones;
        no single zone holds a majority of any one group's replicas
```

---

## 10. What ReduntDB explicitly does NOT do

- **No single global consensus group.** A global group would centralize the write
  path, serialize unrelated partitions, and make one group's health the cluster's
  health — forbidden by ADR-007 and `PLAN.md` §8.5.
- **No custom Raft implementation in Phase 0.** `PLAN.md` §11 Exp. 8 and §14: test an
  **established implementation** first (candidate: **OpenRaft** or `etcd-io/raft`).
  Writing consensus from scratch is a correctness minefield with no Phase 0 payoff.
- **No leaderless / last-write-wins replication** (ScyllaDB/Cassandra style). ReduntDB
  source records are transactional (ADR-005); LWW gives no snapshot isolation and can
  lose updates under clock skew.
- **No distributed transactions on the write path in Phase 1.** Replication makes a
  *single partition* durable on a quorum; multi-partition atomic writes (2PC) are
  **deferred** (ADR-005). A write touching several partitions is explicit and measured,
  not the default.

---

## 11. Consistency and durability implications

- **Durability:** a write is durable once **committed to a quorum and fsynced** there.
  Surviving one replica failure (RF=3) is guaranteed; surviving a second simultaneous
  failure is not.
- **Consistency:** single-partition leader/lease reads are **linearizable**; snapshot
  reads at a `CommitTs` are consistent; follower reads are **bounded-stale** and report
  their staleness. ADR-005's snapshot isolation is **per-node / per-partition** first —
  replication does **not** upgrade it to global snapshot isolation.
- **Across partitions:** there is **no cross-partition atomicity** in Phase 1 (no 2PC);
  a client writing two partitions can observe them become durable at different times.
  This must be documented, not hidden.

**Guarantee-documentation rule (ADR-005 / `PLAN.md` §11 Exp. 3):** never claim "durable
and replicated" from a single-replica write; state exactly which quorum, isolation, and
failure assumptions hold.

---

## 12. Cost of quorum writes

**Facts (structural, to be measured by Experiment 8 / §12):**

- A quorum write pays **one network round trip** to the followers plus **one fsync**
  on each of a majority of replicas before acknowledging. This is the fundamental
  latency floor of replicated writes.
- **Throughput** is bounded by the leader's log append/fsync rate and by network; Raft
  **batching and pipelining** amortize round trips across concurrent writes.
- **Cross-failure-domain placement** raises write latency by the inter-domain RTT;
  cross-region replication multiplies it. Placement policy is therefore a
  latency/durability/availability trade-off, not just a balancing problem.
- **Amortization levers:** batching concurrent writes amortizes one round trip over many
  entries; pipelining overlaps fsync with network; leader-local reads (leases) remove the
  Raft round trip from most reads. A larger RF widens the quorum and lowers availability
  tolerance.

**Recommendation:** keep colocated writes the fast path (ADR-007 §3.5); measure the
quorum-write tax honestly against a single-node durable write rather than assuming
replication is "almost free."

---

## 13. Interaction with projections (async replication vs projection lag)

Projections (ADR-006) are maintained from the **commit log**; their relationship to
replication is subtle and must be explicit.

- **Where projections are maintained.** For an ASYNC/DEFERRED projection, the projection
  worker consumes committed change events. On a **replicated** partition, either:
  (a) each replica deterministically replays the same committed log and maintains its
  **own** copy of the projection (deterministic, no extra coordination, but multiplied
  storage/CPU), or (b) only the leader maintains it and shipping state to followers is
  explicit. **Recommendation (confidence: medium):** favor **(a) deterministic replay
  of committed entries** so that a follower promoted to leader already has a
  consistent projection; revisit if the CPU/storage multiplication proves too costly.
- **ATOMIC projections and replication.** An ATOMIC projection shares the source
  transaction boundary (ADR-006). Under replication that means the projection update
  is part of the **same replicated log entry** as the source write, so it becomes
  durable and visible atomically across the quorum — the strongest and most expensive
  mode, and not the default.
- **Follower reads of projections.** A follower read at `CommitTs T` returns the
  projection state **as applied at T** — possibly older than the leader's. Never report
  it as fresh. End-to-end staleness is the sum of **replication lag** (follower applied
  index trailing leader commit) and **projection lag** (projection worker trailing its
  own applied log): `staleness ~ r + p`. The **lag metadata** (last applied source
  commit, projection version, pending changes, lag) must report both.

---

## 14. Provisional status and open questions

**Provisional.** Everything above is a Phase 0 design target. Experiment 8 (replication
feasibility) will exercise WAL shipping, a Raft library, snapshot transfer,
leader/follower behavior, and recovery after leader failure. No performance claim is
made until §12 measures it.

**Open questions (to resolve or explicitly defer):**

1. **Raft library choice** — OpenRaft vs `etcd-io/raft`; API/model fit, maintenance, and
   features (pre-vote, snapshot, membership). *Verify before adoption.*
2. **Single log vs separate WAL** (§3) and **snapshot format** (§5).
3. **Projection placement under replication** — per-replica deterministic replay vs
   leader-only + state shipping (§13).
4. **Lease overhead** — clock-based lease vs read-index/heartbeat, and clock-skew bounds.
5. **Membership changes** — single-server vs joint-consensus reconfiguration; keeping
   control-plane epochs consistent with Raft membership.
6. **RF policy, learners, witnesses** — per-keyspace RF vs fixed 3; non-voting replicas
   for catch-up; witness replicas for cheap RF=3.
7. **Clock discipline** — whether an HLC (CockroachDB/YugabyteDB style) is adopted for
   cross-partition ordering, and how it is bounded.

---

## References

- Ongaro, D., Ousterhout, J. *In Search of an Understandable Consensus Algorithm (Raft).*
  USENIX ATC 2014. https://raft.github.io/
- Ongaro, D. *Consensus: Bridging Theory and Practice* (Raft dissertation — membership,
  snapshots, pre-vote). 2014. https://web.stanford.edu/~ouster/cgi-bin/papers/OngaroPhD.pdf
- Taft, R. et al. *CockroachDB: The Resilient Geo-Distributed SQL Database.* SIGMOD 2020.
  https://dl.acm.org/doi/10.1145/3318464.3386134
- TiKV documentation (multi-Raft, Regions, Placement Driver). https://tikv.org/docs/
- YugabyteDB architecture (tablets, Raft, masters/tservers).
  https://docs.yugabyte.com/preview/architecture/
- OpenRaft. https://github.com/databendlabs/openraft · `etcd-io/raft`. https://github.com/etcd-io/raft
- Corbett, J. C. et al. *Spanner: Google's Globally-Distributed Database.* OSDI 2012.
  https://research.google/pubs/pub39966/
- Kulkarni, S. S. et al. *Logical Physical Clocks and Consistent Snapshots in Globally
  Distributed Databases.* 2014. https://cse.buffalo.edu/tech-reports/2014-04.pdf
- Internal: [`reduntdb-overview.md`](./reduntdb-overview.md),
  [`../research/cockroachdb.md`](../research/cockroachdb.md),
  [`../research/tikv.md`](../research/tikv.md),
  [`../research/yugabytedb.md`](../research/yugabytedb.md),
  [`recovery.md`](./recovery.md).
