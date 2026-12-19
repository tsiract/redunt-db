//! ReduntDB single-node transactions: MVCC snapshot chains, a write-ahead log,
//! and optimistic concurrency control (ADR-005).
//!
//! This crate is the only place in ReduntDB that assigns *commit timestamps* and
//! orders record versions. It sits directly on the [`redunt_storage::StorageEngine`]
//! substrate, which it treats as an ordered key-value store of opaque byte strings;
//! it never assumes anything about the substrate beyond the `StorageEngine` trait
//! (ADR-001). Record identity, the record codec, and the order-preserving
//! version-key encoding are reused from `redunt-core`/`redunt-storage`
//! (ADR-002, ADR-003, ADR-009) — none of them is re-implemented here.
//!
//! # The transaction contract
//!
//! This is the contract the implementation in this crate actually provides, and
//! which the tests in `tests/` demonstrate. It is deliberately narrower than
//! "full ACID" — the ledger below names what *is* and *is not* guaranteed.
//!
//! ## Lifecycle
//!
//! [`TransactionManager::begin`] returns an owned [`Transaction`] that captures a
//! **snapshot timestamp** equal to the manager's current *visible* timestamp. A
//! transaction buffers its mutations in memory; nothing is persisted until
//! [`Transaction::commit`]. [`Transaction::rollback`] (or simply dropping the
//! transaction) discards the buffer with no observable effect. Lifecycle states
//! are enforced by Rust ownership: `commit`/`rollback` consume the transaction, so
//! an operation after completion is a compile error rather than a runtime error.
//!
//! ## Isolation level
//!
//! **Snapshot isolation** for reads, with **first-committer-wins** optimistic
//! concurrency control for writes. A transaction reads the state as of its
//! snapshot timestamp and never observes another transaction's uncommitted or
//! later-committed writes. This is *not* serializable isolation: it does not
//! detect read-write (write-skew) anomalies, and this crate does not claim it does
//! (`transaction-model.md` §8.1).
//!
//! ## Atomicity
//!
//! A transaction's version writes are materialised into a single
//! [`redunt_storage::WriteBatch`] and applied by one `StorageEngine::commit`, so
//! the substrate applies them all-or-nothing. A transaction that does not commit
//! — because it was rolled back, because it lost an optimistic conflict, or
//! because the process crashed before its commit marker reached the log — leaves
//! **no** version visible to any reader.
//!
//! ## Durability and the commit acknowledgement order
//!
//! Durability is provided by the write-ahead log, not by the substrate's buffer
//! layer, so the acknowledgement order is explicit:
//!
//! 1. append the transaction's `Begin`/`Put` frames to the WAL;
//! 2. append the `Commit` marker;
//! 3. **`fsync` the WAL** — the durability barrier;
//! 4. apply the batch to the storage engine;
//! 5. publish the commit timestamp (the transaction becomes visible);
//! 6. only then return success from `commit`.
//!
//! `commit` returns success only after step 3, so a returned `Ok` implies the
//! transaction's `Commit` marker is on stable storage and recovery will replay it.
//! A userspace `write` is *not* treated as durable — step 3 is an explicit
//! `sync_all`. See `recovery.md` §3 and the durability ledger in the milestone
//! report for the process-crash vs. power-loss distinction.
//!
//! ## Read visibility
//!
//! A reader sees a record version iff its `commit_timestamp <= snapshot_ts`. The
//! version chain is stored newest-first (ADR-009), so a snapshot read is a single
//! bounded range scan. Tombstones are ordinary versions carrying
//! [`redunt_core::FLAG_TOMBSTONE`]; a delete therefore *hides* a record from
//! snapshots at or after it while remaining visible to older snapshots whose
//! writers still need it.
//!
//! ## Conflict detection
//!
//! At commit, each written key is validated against the substrate: if any version
//! with `commit_timestamp > snapshot_ts` exists, another transaction committed a
//! conflicting write and the commit is rejected with [`TxError::Conflict`]. The
//! validate→assign→log→apply→publish sequence runs under one short commit mutex,
//! so it is linearizable; readers and writers never take a whole-database lock
//! (the only serialisation point is the commit critical section).
//!
//! ## Recovery
//!
//! [`TransactionManager::open`] replays the WAL: a transaction's writes are
//! re-applied **iff** its `Commit` marker was durable. Incomplete transactions
//! (no commit marker) are discarded. Replay is idempotent — a version key embeds
//! its commit timestamp, so re-applying a committed transaction overwrites
//! identical bytes — which is why recovery can be run repeatedly without
//! double-applying a transaction.
//!
//! # What this crate does **not** do
//!
//! No distribution, replication, Raft, cluster membership, or wire protocol
//! (`PLAN.md` — these are later milestones). No projection engine or query-backed
//! fields (M4). No garbage collection of superseded versions: version cleanup on
//! the oldest-active-snapshot horizon is deliberately deferred until snapshot
//! safety is demonstrated, so MVCC chains grow monotonically in this milestone.

pub mod error;
pub mod fault;
pub mod index;
pub mod manager;
pub mod tx;
pub mod wal;

pub use error::{Result, TxError};
pub use fault::FaultPoint;
pub use index::IndexConfig;
pub use manager::{RecoveryReport, TransactionManager};
pub use tx::{CommitOutcome, Transaction};
pub use wal::{
    parse_log, ReplayOutcome, Wal, WalRecord, FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
    WAL_FORMAT_VERSION, WAL_HEADER_LEN, WAL_MAGIC,
};
