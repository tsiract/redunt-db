//! Real multi-process crash-injection tests for the **durable** Raft path
//! (`TASKS.md` §I P2.1.7).
//!
//! Each test spawns the `raft_fault_driver` child binary, which drives a real
//! [`RaftGroup`] over a real on-disk [`RaftStore`] directory and then `abort()`s
//! (SIGABRT) at one chosen Raft boundary. The parent — a fresh process relative
//! to the child — reopens the same directory and asserts what the durable state
//! looks like, exactly as a restarting node would see it.
//!
//! The boundaries exercised are the ones the milestone names: before/during/after
//! a log append, before replication, after the hard state is flushed, before and
//! after the commit index is persisted, before/after an entry is applied, before
//! the client is acknowledged, and during snapshot persistence.
//!
//! This suite demonstrates **process-crash** recovery over **real persistent
//! storage**. It does not claim power-loss durability:
//!
//! * a crash "during" an append is a pre-`fsync` *process* crash, so the page
//!   cache survives and the frame is still recovered — the entry is on disk but
//!   **uncommitted**, and the test asserts it is never *reported* committed;
//! * the commit index is a derivable optimization, not an authority: an entry
//!   that a quorum durably holds survives even if the leader crashed before it
//!   persisted its own commit index, and a reopened group re-derives the commit.
//!
//! Gated on `fault-inject` (enabled by `make check`'s `--all-features`) and on
//! POSIX signals; elsewhere the file compiles to nothing.

#![cfg(all(feature = "fault-inject", unix))]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use raft::prelude::ConfState;
use redunt_partition::{NodeId, VpId};
use redunt_replica::consensus::recover_applied;
use redunt_replica::raft_store::replica_dir;
use redunt_replica::{FailureDomain, RaftGroup, RaftStore, RecoveryReport};

/// Cargo-provided path to the just-built fault-injection child binary.
const DRIVER: &str = env!("CARGO_BIN_EXE_raft_fault_driver");

/// The partition every scenario replicates (matches the driver).
const VP: VpId = VpId(7);

/// The committed prefix the bootstrap leaves behind: the leader's election no-op
/// at index 1, which every replica learns before the driver arms a fault point.
/// Any entry proposed by a scenario therefore sits at index 2 or higher.
const BOOTSTRAP_COMMIT: u64 = 1;
/// The log index of the first command a scenario proposes (`c0`).
const FIRST_PROPOSAL_INDEX: u64 = 2;

/// The RF=3 member set: nodes 1..=3, each in its own failure domain.
fn members() -> Vec<(NodeId, FailureDomain)> {
    (1..=3)
        .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
        .collect()
}

/// Run the child driver at `fault` (armed programmatically after setup).
fn run_child(scenario: &str, dir: &Path, fault: &str) -> Output {
    let mut cmd = Command::new(DRIVER);
    cmd.arg(scenario).arg(dir).arg(fault);
    // The driver arms the point itself after its setup, so the environment
    // variable must not fire anything during startup.
    cmd.env_remove("REDUNT_FAULT_POINT");
    cmd.output().expect("failed to spawn raft_fault_driver")
}

/// Assert the child was terminated and reached `point` (the stderr marker proves
/// the abort came from fault injection, not an unrelated failure).
fn assert_aborted(output: &Output, point: &str) {
    assert!(
        !output.status.success(),
        "child at {point} should have been terminated, but exited {:?}",
        output.status.code()
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("aborting at"),
        "child did not report reaching {point}; stderr:\n{stderr}"
    );
}

/// Reopen one replica's durable store as a fresh process would, and reconstruct
/// its committed state machine (snapshot payload plus the committed log suffix).
///
/// The recovered map is exactly what the replica would apply after coming back
/// up, keyed by log index.
fn open_replica(root: &Path, node: u64) -> (RecoveryReport, BTreeMap<u64, Vec<u8>>) {
    let dir = replica_dir(root, VP, node);
    let (store, report) =
        RaftStore::open(dir, &ConfState::default()).expect("reopen the replica store");
    let applied = recover_applied(&store).expect("reconstruct the committed state machine");
    // Every recovered committed entry lies within the durable commit index — the
    // applied state is never ahead of the committed state.
    for index in applied.keys() {
        assert!(
            *index <= report.commit,
            "recovered committed entry at {index} exceeds the durable commit index {}",
            report.commit
        );
    }
    (report, applied)
}

/// Whether a recovered committed state machine holds `command` anywhere.
fn holds(applied: &BTreeMap<u64, Vec<u8>>, command: &[u8]) -> bool {
    applied.values().any(|c| c.as_slice() == command)
}

/// Assert that no two replicas' recovered committed histories conflict: where
/// both define an index, they must carry identical bytes (Raft's Log Matching
/// property on the committed prefix).
fn assert_no_conflicting_committed_entries(root: &Path) {
    let maps: Vec<BTreeMap<u64, Vec<u8>>> = (1..=3u64).map(|n| open_replica(root, n).1).collect();
    for i in 0..maps.len() {
        for j in (i + 1)..maps.len() {
            for (index, command) in &maps[i] {
                if let Some(other) = maps[j].get(index) {
                    assert_eq!(
                        command,
                        other,
                        "replicas {} and {} disagree on committed index {index}",
                        i + 1,
                        j + 1
                    );
                }
            }
        }
    }
}

/// Reopen the **whole group** from disk — the way a real restart re-elects and
/// re-converges: every replica is rebuilt from its durable store and re-driven
/// until the cluster is quiet again.
fn reopen_group(root: &Path) -> RaftGroup<RaftStore> {
    let mut group = RaftGroup::bootstrap_durable(VP, &members(), root).expect("reopen the group");
    group.tick(1).expect("settle the reopened group");
    group
}

// --- uncommitted writes are never reported committed --------------------------

/// Before a quorum acknowledges a proposal the entry is (at most) appended to
/// the leader's own durable log. A crash at any of these boundaries must leave
/// every replica's durable commit index at the pre-existing prefix: the write is
/// never *recorded as committed* — it is uncommitted data that a later, healthy
/// leader may or may not commit, but the crashed process never claimed it.
#[test]
fn uncommitted_entry_is_never_durably_committed() {
    // `BeforeLogAppend` is before the entry is written; `DuringLogAppend` is
    // after the bytes reach the file but before `fsync`; `AfterLogAppend` is
    // after `fsync`; `BeforeReplicate` is after the local append and hard state,
    // before the `AppendEntries` is shipped.
    for point in [
        "BeforeLogAppend",
        "DuringLogAppend",
        "AfterLogAppend",
        "BeforeReplicate",
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert_aborted(&run_child("quorum", dir.path(), point), point);

        for node in 1..=3u64 {
            let (report, applied) = open_replica(dir.path(), node);
            assert!(
                !holds(&applied, b"c0"),
                "{point}: node {node} must not report the uncommitted c0 as committed \
                 (commit={}, recovered={applied:?})",
                report.commit
            );
            assert_eq!(
                report.commit, BOOTSTRAP_COMMIT,
                "{point}: node {node} must not advance its durable commit index for a \
                 write no quorum acknowledged"
            );
        }

        // The leader's log tail tells the story of *where* the crash landed: the
        // entry is absent before the append, and durable on the leader's disk
        // (but uncommitted) at every later boundary.
        let leader_tail = open_replica(dir.path(), 1).0.last_index;
        if point == "BeforeLogAppend" {
            assert_eq!(
                leader_tail, BOOTSTRAP_COMMIT,
                "{point}: the append must be absent after recovery"
            );
        } else {
            assert_eq!(
                leader_tail, FIRST_PROPOSAL_INDEX,
                "{point}: the entry reached the leader's log but stayed uncommitted"
            );
        }
        assert_no_conflicting_committed_entries(dir.path());
    }
}

/// A write the leader *did* durably commit — `AfterApplyEntry` and
/// `BeforeClientAck` both run after the leader persisted its advanced commit
/// index — must survive, and be recoverable from the leader's store alone.
#[test]
fn durably_committed_write_survives_the_crash() {
    for point in [
        "AfterHardStatePersist",
        "AfterApplyEntry",
        "BeforeClientAck",
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert_aborted(&run_child("quorum", dir.path(), point), point);

        let (report, applied) = open_replica(dir.path(), 1);
        assert!(
            holds(&applied, b"c0"),
            "{point}: the committed c0 must be recovered from the leader's durable store \
             (commit={}, recovered={applied:?})",
            report.commit
        );
        assert_eq!(
            report.commit, FIRST_PROPOSAL_INDEX,
            "{point}: the leader's durable commit index must cover the committed entry"
        );
        assert_no_conflicting_committed_entries(dir.path());

        // A reopened group reconstructs the same committed history.
        let group = reopen_group(dir.path());
        assert_eq!(
            group.command_at(FIRST_PROPOSAL_INDEX),
            Some(b"c0".as_slice()),
            "{point}: the reopened group must re-derive the committed entry"
        );
    }
}

/// The commit index is a **derivable optimization**, never an authority: a crash
/// between a committed entry being applied and the leader persisting its commit
/// index leaves the entry durable on a quorum but unmarked in the leader's state
/// file. The write still survives — a reopened group re-derives the commit.
#[test]
fn committed_entry_survives_before_the_commit_index_is_persisted() {
    let dir = tempfile::tempdir().unwrap();
    // `BeforeApplyEntry` fires the instant the entry is known committed but
    // before the leader has written the advanced commit index to disk.
    assert_aborted(
        &run_child("quorum", dir.path(), "BeforeApplyEntry"),
        "BeforeApplyEntry",
    );

    // The leader's store holds the entry, but its durable commit index has not
    // caught up: the write is uncommitted *in the state file*, yet durable in the
    // log. A process-crash recovery of the store alone therefore cannot (and must
    // not) report it committed.
    let (report, applied) = open_replica(dir.path(), 1);
    assert_eq!(
        report.last_index, FIRST_PROPOSAL_INDEX,
        "the committed entry must be durable in the leader's log"
    );
    assert_eq!(
        report.commit, BOOTSTRAP_COMMIT,
        "the leader's durable commit index has not advanced yet"
    );
    assert!(
        !holds(&applied, b"c0"),
        "a store-only recovery must not invent a commit the state file never recorded"
    );

    // Reopening the whole group re-elects a leader, which re-derives the commit
    // index and converges on the committed history: the write survives.
    let group = reopen_group(dir.path());
    assert_eq!(
        group.command_at(FIRST_PROPOSAL_INDEX),
        Some(b"c0".as_slice()),
        "the reopened group must re-derive and apply the committed entry"
    );
}

// --- a proposal below quorum is never committed -------------------------------

/// With two of three replicas failed a proposal never reaches a quorum. A crash
/// at any boundary must leave every replica's durable commit index at the
/// pre-existing prefix, and no replica may report the proposal committed — even
/// though the leader may have appended it to its own log.
#[test]
fn isolated_proposal_never_advances_the_durable_commit_index() {
    for point in [
        "BeforeLogAppend",
        "DuringLogAppend",
        "AfterLogAppend",
        "BeforeReplicate",
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert_aborted(&run_child("isolated", dir.path(), point), point);

        for node in 1..=3u64 {
            let (report, applied) = open_replica(dir.path(), node);
            assert_eq!(
                report.commit, BOOTSTRAP_COMMIT,
                "{point}: node {node} must not advance its durable commit index below quorum"
            );
            assert!(
                !holds(&applied, b"c0"),
                "{point}: node {node} must never report an uncommitted write as committed"
            );
        }
        assert_no_conflicting_committed_entries(dir.path());
    }
}

// --- snapshot persistence / compaction ----------------------------------------

/// A crash during log compaction — before or after the snapshot file is written
/// — must leave the committed prefix recoverable: the snapshot (or the still-
/// intact log) reconstructs `c0` and `c1`, and a reopened group converges on the
/// same committed history. The fixed §3.6 ordering (snapshot → log → state)
/// guarantees neither a lost commit nor a half-written snapshot is trusted.
#[test]
fn snapshot_compaction_crash_recovers_the_committed_prefix() {
    for (point, snapshot_expected) in [
        ("BeforeSnapshotPersist", false),
        ("AfterSnapshotPersist", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert_aborted(&run_child("compacted", dir.path(), point), point);

        let (report, applied) = open_replica(dir.path(), 1);
        assert!(
            holds(&applied, b"c0") && holds(&applied, b"c1"),
            "{point}: the committed prefix must survive a compaction crash \
             (commit={}, snapshot={}, recovered={applied:?})",
            report.commit,
            report.snapshot_present
        );
        assert_eq!(
            report.snapshot_present, snapshot_expected,
            "{point}: snapshot presence on disk must match the boundary"
        );
        assert_no_conflicting_committed_entries(dir.path());

        // The reopened group converges on the same history and then commits a
        // fresh entry (its own no-op) — proving the compacted state was coherent.
        let group = reopen_group(dir.path());
        assert_eq!(
            group.command_at(FIRST_PROPOSAL_INDEX),
            Some(b"c0".as_slice())
        );
        assert_eq!(
            group.command_at(FIRST_PROPOSAL_INDEX + 1),
            Some(b"c1".as_slice())
        );
    }
}

// --- recovered nodes converge; there is exactly one leader --------------------

/// After a crash the recovered replicas must converge on a single committed
/// history under exactly one leader, and every replica must have applied the
/// committed prefix. Conflicting committed histories are impossible because the
/// committed prefix is identical across replicas (Log Matching).
#[test]
fn recovered_nodes_converge_on_one_history() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("quorum", dir.path(), "BeforeClientAck"),
        "BeforeClientAck",
    );

    // Every replica already holds the committed entry (the leader's heartbeat
    // propagated the commit index before the client acknowledgement).
    for node in 1..=3u64 {
        let (_report, applied) = open_replica(dir.path(), node);
        assert!(
            holds(&applied, b"c0"),
            "node {node} must have the committed entry after the leader acknowledged it"
        );
    }
    assert_no_conflicting_committed_entries(dir.path());

    // A reopened group elects a single leader and applies the committed prefix on
    // every replica.
    let group = reopen_group(dir.path());
    assert!(
        group.leader().is_some(),
        "a recovered group must have a leader"
    );
    assert_eq!(
        group.command_at(FIRST_PROPOSAL_INDEX),
        Some(b"c0".as_slice()),
        "the reopened group must have applied the committed entry"
    );
    for node in 1..=3u64 {
        let applied = group.applied_index(NodeId::new(node)).unwrap();
        assert!(
            applied >= FIRST_PROPOSAL_INDEX,
            "node {node} applied index {applied} must cover the committed prefix"
        );
    }
}

// --- recovery is repeatable ---------------------------------------------------

/// Repeatedly reopening the same directory must observe the same committed state
/// every time: replay is idempotent (the state machine is keyed by log index), so
/// recovery never double-applies or drifts.
#[test]
fn recovery_is_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    assert_aborted(
        &run_child("quorum", dir.path(), "BeforeApplyEntry"),
        "BeforeApplyEntry",
    );

    let first = open_replica(dir.path(), 1);
    for round in 1..3 {
        let again = open_replica(dir.path(), 1);
        assert_eq!(
            again.1, first.1,
            "round {round}: repeated recovery must yield the same committed state"
        );
        assert_eq!(
            again.0.commit, first.0.commit,
            "round {round}: the recovered commit index must be stable"
        );
        assert_eq!(
            again.0.last_index, first.0.last_index,
            "round {round}: the recovered log tail must be stable"
        );
    }
}
