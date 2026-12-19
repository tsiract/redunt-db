//! ReduntDB replication feasibility (WS8/M8; [`replication.md`]).
//!
//! This crate validates the *replication contract* of ReduntDB's per-partition
//! Raft design without implementing consensus:
//!
//! * [`log`] — the replicated log (the per-partition Raft log == the replicated
//!   WAL): term-stamped entries, snapshot-boundary compaction, and truncation.
//! * [`group`] — the **log-shipping harness**: an RF-N (default 3) replica group
//!   with leader-based **quorum commit**, leader failover, snapshot-vs-incremental
//!   catch-up, and failure-domain-aware placement.
//! * [`consensus`] — the **real** per-partition Raft path (P1.5d), driving the
//!   **established** `etcd-io/raft` state machine (per-partition groups, quorum
//!   writes, leader-based writes, follower reads with reported lag, log
//!   compaction + snapshot transfer, and membership change). ReduntDB never
//!   implements Raft itself (replication.md §10).
//! * [`read`] — the three read modes, with follower reads that report their lag.
//! * [`contract`] — the encoded, machine-checkable **consistency/durability
//!   contract** (quorum, tolerances, and what Phase 1 explicitly does not do).
//!
//! ```text
//! leader --append(+fsync)--> quorum ack (2 of 3) --> commit --> apply
//!                                   |  below quorum => Pending (not durable)
//! ```
//!
//! ## Scope — and the honesty boundary
//!
//! [`group`] is the Phase 0 / M8 **feasibility simulator**: deterministic and
//! dependency-light (only `thiserror` plus the sibling `redunt-partition`
//! identity/placement types). It does **not** implement Raft — no
//! terms/votes/`RequestVote`, no `AppendEntries`-failure semantics, no
//! log-conflict resolution, no pre-vote, and no membership change. It remains the
//! honest model of the data-plane flow (quorum commit, failover outcome,
//! catch-up path, placement spread) and of the validated, documented **contract**
//! the real protocol must satisfy.
//!
//! [`consensus`] is the **real** path (P1.5d). ReduntDB never writes a custom
//! Raft (replication.md §10); instead it *drives* the established
//! [`raft`](https://docs.rs/raft) crate (`etcd-io/raft`, the synchronous state
//! machine behind TiKV) — chosen over OpenRaft precisely because it has **no
//! async runtime in its API**, matching ADR-008's fully synchronous model.
//!
//! Neither path implements distributed transactions (2PC — deferred, ADR-005),
//! and neither makes a performance claim (nothing here is measured; the
//! quorum-write tax is an Experiment 8 / §12 question).
//!
//! [`replication.md`]: ../../docs/plans/architecture/replication.md

pub mod consensus;
pub mod contract;
pub mod error;
pub mod group;
pub mod log;
pub mod raft_store;
pub mod read;

pub use consensus::RaftGroup;
pub use contract::{
    quorum, tolerated_replica_failures, Consistency, ConsistencyContract,
    DEFAULT_REPLICATION_FACTOR,
};
pub use error::{Error, Result};
pub use group::{CatchUp, Commit, FailureDomain, ReplicaGroup};
pub use log::{LogEntry, ReplicatedLog};
pub use raft_store::{MutableStorage, RaftStore, RecoveryReport};
pub use read::{FollowerRead, ReadMode};
