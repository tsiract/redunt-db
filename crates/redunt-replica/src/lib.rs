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
//! * [`read`] — the three read modes, with follower reads that report their lag.
//! * [`contract`] — the encoded, machine-checkable **consistency/durability
//!   contract** (quorum, tolerances, and what Phase 1 explicitly does not do).
//!
//! ```text
//! leader --append(+fsync)--> quorum ack (2 of 3) --> commit --> apply
//!                                   |  below quorum => Pending (not durable)
//! ```
//!
//! ## Scope (Phase 0 / M8) — and the honesty boundary
//!
//! This is a **feasibility simulator**, deterministic and dependency-light (only
//! `thiserror` plus the sibling `redunt-partition` identity/placement types). It
//! does **not** implement Raft: no terms/votes/`RequestVote`, no
//! `AppendEntries`-failure semantics, no log-conflict resolution, no pre-vote, and
//! no membership change. Phase 0 **must not write a custom Raft** (replication.md
//! §10); the real protocol is to be supplied by an **established library**
//! (OpenRaft or `etcd-io/raft`) in the deferred Experiment 8 spike. What this
//! crate *does* provide is the validated, documented **contract** those libraries
//! must satisfy, and an honest model of the data-plane flow (quorum commit,
//! failover outcome, catch-up path, placement spread).
//!
//! It also does **not** implement distributed transactions (2PC — deferred,
//! ADR-005), and it makes **no performance claim** (nothing here is measured; the
//! quorum-write tax is an Experiment 8 / §12 question).
//!
//! [`replication.md`]: ../../docs/plans/architecture/replication.md

pub mod contract;
pub mod error;
pub mod group;
pub mod log;
pub mod read;

pub use contract::{
    quorum, tolerated_replica_failures, Consistency, ConsistencyContract,
    DEFAULT_REPLICATION_FACTOR,
};
pub use error::{Error, Result};
pub use group::{CatchUp, Commit, FailureDomain, ReplicaGroup};
pub use log::{LogEntry, ReplicatedLog};
pub use read::{FollowerRead, ReadMode};
