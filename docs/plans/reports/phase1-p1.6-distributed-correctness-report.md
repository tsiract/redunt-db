# ReduntDB — P1.6 Distributed-Correctness Report

> Status: **implemented** (Phase 1, milestone P1.6 — `PLAN.md` §20.10). This is the written
> distributed-correctness report the milestone requires: the failure scenarios, the invariants
> verified against each, the automated evidence, and the residual risks.
>
> Companion milestone reports: [`phase1-p1.2-correctness-report.md`](./phase1-p1.2-correctness-report.md)
> (single-node correctness) and its [fault matrix](./phase1-p1.2-fault-matrix.md).

---

## 1. Objective and scope

Validate consistency, replication, and recovery **across the cluster**, on a **real multi-node
harness with no mocks**. P1.2 proved the integrated single-node path recovers from real
child-process faults; P1.6 extends the same discipline to the distributed data path — node crash,
network partition / split-brain, replica loss, rolling restart, and rebalance-under-load — and
checks the consistency the system advertises, recovery/rebalance convergence, cluster-wide
backup/restore, and behaviour under concurrent load.

Every data-path scenario runs against **real OS processes** serving the **real** `redunt-server`
(data plane, shard runtime, node transport, control-plane routing) and the **real** per-partition
`etcd-io/raft` groups. Fault injection is a **real** `SIGKILL` of a process or a **real** severing
of live TCP sockets through a transparent relay — never an in-process shortcut. The consistency
contract is checked against the **real** `RaftGroup`, not the M8 simulator.

---

## 2. Failure scenarios

Each scenario names the automated test that drives it and the invariant(s) it checks (§3).

| # | Scenario | What is really done | Test |
|---|----------|---------------------|------|
| 1 | **Cluster boot** | Three real node processes boot (each its own client-wire listener **and** node-to-node transport) and serve. | `three_real_nodes_boot_listen_and_serve` |
| 2 | **Cross-node routing** | Per-table requests route across the real nodes (host sets pairwise disjoint and covering; node 1 does not own everything) and every row reads back through every node. | `per_table_requests_route_across_nodes_and_read_back_everywhere` |
| 3 | **Node crash + restart** | An owner process is `SIGKILL`ed; while down its partitions are **unavailable** through survivors (never a stale second copy); it restarts over the same data dir with its placement and committed rows intact. | `a_crashed_node_restarts_with_its_committed_rows_intact` |
| 4 | **Network partition** | A live-but-unreachable owner serves only its own tables (no stale copy from survivors); the cluster reconverges once the link heals. | `a_network_partition_serves_no_stale_copy_and_heals` |
| 5 | **Split-brain** | A `{1} \| {2,3}` split serves each table on exactly one side and no other — no double-serve. | `a_split_cluster_never_double_serves_a_table` |
| 6 | **Rolling restart** | Every node is restarted in turn; placement is preserved and no committed row is lost. | `a_rolling_restart_preserves_every_committed_row` |
| 7 | **Majority loss** | Two of three nodes are down; no committed data is lost once they return. | `losing_a_majority_of_nodes_loses_no_committed_data` |
| 8 | **Cluster-wide backup/restore** | Every node process is crashed, each node's real data dir is archived with the `redunt-ops` container (`node{id}.redunt`), each archive is restored into a **fresh** dir, and every node is restarted on it. | `a_cluster_wide_backup_restores_every_committed_row` |
| 9 | **Concurrent load on a larger cluster** | A **five-node** cluster serves four writer threads (distinct gateways, disjoint table ranges) and two continuous reader threads; every acknowledged write stays durable and reachable through every node. | `a_five_node_cluster_serves_a_concurrent_load_without_losing_a_committed_row` |
| 10 | **Advertised read consistency** | Linearizable leader/lease reads observe every prior commit (and never an uncommitted write); bounded-stale follower reads never overstate freshness. | `read_consistency.rs` (7 tests) |
| 11 | **Recovery / rebalance convergence under load** | A rebalance plans inertly, installs only at the atomic epoch-bump cut-over (fencing old owners), converges while load runs, and repeated joins/leaves lose or split no VP. | `rebalance_convergence.rs` (4 tests) |
| 12 | **Consistency/durability contract** | Every field of the encoded contract is enforced against the real `RaftGroup`; every failure mode has a test. | `contract.rs` (7 tests) |

---

## 3. Invariants verified

Each invariant is asserted by the automated tests named in §2.

| Invariant | Meaning | Verified by (scenario #) |
|-----------|---------|--------------------------|
| **Committed-data durability** | Every write acknowledged as committed remains present and readable after any single-node fault, rolling restart, majority loss, or a cluster-wide backup/restore round trip. | 3, 6, 7, 8, 9 |
| **No split-brain / no double-serve** | A table is served on exactly one side of any partition; ownership is exclusive and fenced by epoch, so no two owners ever serve the same table. | 4, 5 |
| **No stale second copy** | When an owner is unreachable (crashed or partitioned away), its partitions are **unavailable** through survivors — never served from a stale replica. | 3, 4 |
| **Advertised read consistency** | Linearizable leader and lease reads observe every prior commit and never an uncommitted one; bounded-stale follower reads report their true applied index and true lag, and never overstate freshness (index ≤ group commit). | 10 |
| **Leader-only writes** | A write is accepted only on the elected leader; a non-leader is rejected (`Error::NotLeader`) and no leader means writes fail (`Error::NoLeader`) rather than being lost. | 12 |
| **Quorum commit / honest pending** | A write commits only with a majority ack; below quorum it stays `Pending` and the commit index does not move. | 12 |
| **No last-write-wins on leader failure** | Losing the leader forces an election before commits resume; a committed prefix survives replica loss and the loser catches up to the commit index. | 12 |
| **Per-partition independence** | Sibling partitions keep independent consensus (no global consensus group, no 2PC): failing one group’s leader, or driving one below quorum, leaves a sibling group’s term/commit/leader untouched. | 12 |
| **Rebalance convergence without loss** | A rebalance installs only at the atomic cut-over, the write path never rolls back to an older epoch, and repeated joins/leaves converge to a fixed point set by the final membership with `vp_count` and every VP’s records invariant. | 11 |
| **Placement correctness** | Every table is owned exactly once and placement spreads across the member set; routing/placement survives restart and restore. | 2, 3, 7, 8, 9 |
| **Contract ↔ behaviour agreement** | The published `ConsistencyContract` numbers (`quorum`, `tolerates_replica_failures`) equal the computed Raft rules and its `describe()` text. | 12 |

### 3.1 Why a table is never double-served

A partition is served only by its epoch-fenced owner: a request for a table is routed to
`cluster.owner_of(name)` and executed locally if the node is the owner, else forwarded to the
owner’s node transport. During a split, the side that does not host the owner forwards (or
fails); it does **not** read from a local replica of another node’s partition. When an owner is
gone, the survivors cannot reach it, so the partition is unavailable rather than served from a
stale copy — the “no double-serve / no stale copy” assertions in scenarios 3–5 check this
end-to-end over real sockets.

### 3.2 Why the contract cannot drift from behaviour

`contract.rs` asserts each documented field against a live `RaftGroup` driven by `etcd-io/raft`,
so a change to the consensus behaviour that violated the published contract would fail the tests,
not silently diverge from the paper contract.

---

## 4. Evidence

All evidence is automated and runs under `make check`, so it is reproducible from a clean
checkout. The distributed harness boots real node processes via the test-only binary
[`crates/redunt-server/src/bin/cluster_node.rs`](../../../crates/redunt-server/src/bin/cluster_node.rs)
(`doc = false`, never part of the library API).

| Suite | File | Tests |
|-------|------|-------|
| Distributed cluster + faults + backup/restore + scale (P1.6a/b/e/f) | [`crates/redunt-server/tests/distributed.rs`](../../../crates/redunt-server/tests/distributed.rs) | 9 |
| Advertised read consistency (P1.6c) | [`crates/redunt-replica/tests/read_consistency.rs`](../../../crates/redunt-replica/tests/read_consistency.rs) | 7 |
| Recovery / rebalance convergence under load (P1.6d) | [`crates/redunt-cluster/tests/rebalance_convergence.rs`](../../../crates/redunt-cluster/tests/rebalance_convergence.rs) | 4 |
| Consistency / durability contract as tests (P1.6g) | [`crates/redunt-replica/tests/contract.rs`](../../../crates/redunt-replica/tests/contract.rs) | 7 |

The distributed suite’s fault injection is a **controllable, transparent per-link TCP relay**
between every directed pair of nodes: while enabled it forwards every byte unchanged, and a
*cut* genuinely severs the live sockets and refuses new ones while the node processes stay up —
modelling a real network partition distinctly from a crash.

`make check` is green: determinism, `cargo fmt --check`, clippy `-D warnings`, rustdoc
`-D warnings`, build, the full test suite, and the duplicate-code gate.

---

## 5. Completion gates (`PLAN.md` §20.10)

1. **Defined failure scenarios complete with no committed-data loss and no split-brain (ownership
   fencing verified).** Met — scenarios 3–9; invariants *Committed-data durability*, *No
   split-brain / no double-serve*, *No stale second copy*.
2. **Reads satisfy the consistency they advertise; follower reads never overstate freshness.**
   Met — scenario 10; invariant *Advertised read consistency*.
3. **Recovery and rebalancing converge under load without data loss.** Met — scenario 11;
   invariant *Rebalance convergence without loss*.
4. **A written distributed-correctness report records the scenarios, checked invariants, and
   residual risks.** Met — this document.

The milestone’s requirements are also met: a **real multi-node harness with no mocks** (the
`cluster_node` binary + `distributed.rs` drive real processes over loopback TCP); the encoded
consistency/durability contract is enforced by tests (`contract.rs`); and every failure mode has
a test (scenarios 3–12).

---

## 6. Residual risks (honest limits of the evidence)

The invariants above hold **for the modelled faults on a real multi-node harness**. This report
does **not** claim the following:

- **Power-loss durability.** Node faults are induced by `SIGKILL`, which models a process crash,
  not a power cut; media-level reordering/flush lies are not modelled (see the P1.2 report §5).
- **TLS/auth on the node-to-node transport, and a fully hardened network model.** The harness
  severs and restores links and crashes processes; it does not model packet reordering,
  duplication, corruption, asymmetric partial partitions, or Byzantine behaviour.
- **Unbounded scale and duration.** Scenario 9 runs a five-node cluster with a bounded writer/
  reader workload; it is a correctness check, not a soak test, and makes **no** performance or
  throughput claim (per the no-fabrication rule, no benchmark number is stated here).
- **Wired durability of the Raft log to the WAL.** The real `RaftGroup` path uses in-memory
  `MemStorage` for the Raft log/hard state; wiring the replicated log to the durable WAL and
  snapshotting the real engine into the data path is cluster/server integration not yet claimed
  by P1.6 (see `replication.md` §10 and the `redunt-replica` scope boundary).
- **Self-replicating control plane.** The control plane is not itself replicated here; its
  self-replication is delegated to the same Raft library and remains a follow-up.
- **Distributed transactions.** No cross-partition atomic commit (2PC) exists or is claimed
  (deferred, ADR-005); scenario 12 checks precisely that partitions are independent.
- **Hotspot auto-splitting and live VP splitting.** Not implemented; out of scope.
- **Runtime-profile coverage.** The faults are injected at the enumerated boundaries (crash,
  partition, relay cut, majority loss, restart); faults at other code locations (e.g. inside the
  substrate) are not modelled.
