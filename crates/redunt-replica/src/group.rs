//! The per-partition **log-shipping harness** (replication.md §3, §5, §8).
//!
//! A [`ReplicaGroup`] models one virtual partition's independent Raft group —
//! RF=3 replicas placed on three nodes, each with its own copy of the
//! [replicated log](crate::log). It exercises the *data-plane flow* the design
//! depends on:
//!
//! * **leader-based quorum commit** — a proposal is appended on the leader,
//!   shipped to live followers, and committed only once a **majority** acks it
//!   ([`ReplicaGroup::propose`]); below quorum it is honestly
//!   [`Commit::Pending`], never reported durable;
//! * **leader failover** — [`ReplicaGroup::elect_successor`] models the *outcome*
//!   of a Raft election (only the most up-to-date live replica can win) while the
//!   election algorithm itself stays delegated to an established library;
//! * **catch-up** — [`ReplicaGroup::catch_up`] decides snapshot vs incremental
//!   replay, and [`ReplicaGroup::install_snapshot`] applies the snapshot so the
//!   follower resumes incremental shipping;
//! * **topology-aware placement** — replicas carry a [`FailureDomain`], and
//!   [`ReplicaGroup::spans_distinct_domains`] checks a single domain cannot take a
//!   quorum (replication.md §9).
//!
//! ## Honesty boundary
//!
//! This is a **deterministic simulator**, not a consensus implementation. It does
//! not implement terms/votes/AppendEntries-failure semantics, log-conflict
//! resolution, pre-vote, or membership change. It models the *contract* (quorum,
//! commit, catch-up, fencing-relevant indices) so the design can be validated and
//! documented; the real protocol is to be provided by an established Raft library
//! (OpenRaft or `etcd-io/raft`) in the deferred Experiment 8 spike, which Phase 0
//! must not reimplement (replication.md §10).

use std::collections::BTreeSet;
use std::fmt;

use redunt_partition::{NodeId, VpId};

use crate::error::{Error, Result};
use crate::log::ReplicatedLog;
use crate::read::FollowerRead;

/// A failure domain — a rack, host, or availability zone (replication.md §9).
///
/// The three replicas of a partition should occupy **distinct** domains so one
/// domain failure cannot remove a quorum.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FailureDomain(pub u32);

impl FailureDomain {
    /// Wrap a domain identifier.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// The raw identifier.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for FailureDomain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "domain-{}", self.0)
    }
}

/// The outcome of a proposal through the leader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    /// A quorum acknowledged the entry: it is durable and committed.
    Committed {
        /// The committed log index.
        index: u64,
        /// The leader term the entry was written under.
        term: u64,
        /// The number of replicas that acknowledged (leader included).
        acks: usize,
    },
    /// The entry was appended on the reachable replicas but **no quorum** acked
    /// it: it is *not* durable and must not be reported as success.
    Pending {
        /// The (appended but uncommitted) log index.
        index: u64,
        /// The leader term the entry was written under.
        term: u64,
        /// The number of replicas that acknowledged (leader included).
        acks: usize,
    },
}

impl Commit {
    /// Whether the write reached quorum (and is thus durable).
    pub fn is_committed(&self) -> bool {
        matches!(self, Commit::Committed { .. })
    }

    /// The log index the entry occupies (whether or not it committed).
    pub fn index(&self) -> u64 {
        match *self {
            Commit::Committed { index, .. } | Commit::Pending { index, .. } => index,
        }
    }
}

/// How a lagging replica catches up (replication.md §5, §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatchUp {
    /// The needed entries are still retained: ship them from `from_index`.
    Incremental {
        /// The first index the follower needs.
        from_index: u64,
    },
    /// The needed entries were compacted away: transfer a full snapshot at
    /// `at_index`, then resume incremental shipping.
    Snapshot {
        /// The snapshot index to install.
        at_index: u64,
    },
}

/// One replica's simulated state within a group.
#[derive(Clone, Debug)]
struct Replica {
    node: NodeId,
    domain: FailureDomain,
    log: ReplicatedLog,
    applied_index: u64,
    alive: bool,
}

/// A single virtual partition's RF-N replica group and log-shipping harness.
#[derive(Clone, Debug)]
pub struct ReplicaGroup {
    vp: VpId,
    term: u64,
    leader: NodeId,
    quorum: usize,
    commit_index: u64,
    replicas: Vec<Replica>,
}

impl ReplicaGroup {
    /// Form a group for `vp` from `members` (node, failure domain) pairs, with
    /// `leader` as the initial leader.
    ///
    /// The replication factor is `members.len()`. Members must be non-empty and
    /// distinct, and `leader` must be one of them.
    pub fn new(vp: VpId, members: &[(NodeId, FailureDomain)], leader: NodeId) -> Result<Self> {
        if members.is_empty() {
            return Err(Error::ZeroReplicationFactor);
        }
        let mut seen = BTreeSet::new();
        for (node, _) in members {
            if !seen.insert(*node) {
                return Err(Error::DuplicateNode { node: *node });
            }
        }
        if !seen.contains(&leader) {
            return Err(Error::UnknownNode { node: leader });
        }
        let rf = members.len();
        let replicas = members
            .iter()
            .map(|(node, domain)| Replica {
                node: *node,
                domain: *domain,
                log: ReplicatedLog::new(),
                applied_index: 0,
                alive: true,
            })
            .collect();
        Ok(Self {
            vp,
            term: 1,
            leader,
            quorum: rf / 2 + 1,
            commit_index: 0,
            replicas,
        })
    }

    /// The partition this group replicates.
    pub fn vp(&self) -> VpId {
        self.vp
    }

    /// The current leader term.
    pub fn term(&self) -> u64 {
        self.term
    }

    /// The current leader.
    pub fn leader(&self) -> NodeId {
        self.leader
    }

    /// The majority quorum size (leader included).
    pub fn quorum(&self) -> usize {
        self.quorum
    }

    /// The replication factor (group size).
    pub fn replication_factor(&self) -> usize {
        self.replicas.len()
    }

    /// The durably committed index (advanced only on a quorum commit).
    pub fn commit_index(&self) -> u64 {
        self.commit_index
    }

    /// The highest appended index of any replica.
    pub fn last_index(&self) -> u64 {
        self.replicas
            .iter()
            .map(|r| r.log.last_index())
            .max()
            .unwrap_or(0)
    }

    /// The member nodes, ascending.
    pub fn nodes(&self) -> Vec<NodeId> {
        let mut nodes: Vec<NodeId> = self.replicas.iter().map(|r| r.node).collect();
        nodes.sort_unstable();
        nodes
    }

    /// Whether every member occupies a distinct failure domain (replication.md §9).
    pub fn spans_distinct_domains(&self) -> bool {
        let domains: BTreeSet<FailureDomain> = self.replicas.iter().map(|r| r.domain).collect();
        domains.len() == self.replicas.len()
    }

    /// Whether `node` is currently alive.
    pub fn is_alive(&self, node: NodeId) -> Result<bool> {
        Ok(self.replica(node)?.alive)
    }

    /// Propose a command through the current leader.
    pub fn propose(&mut self, command: impl Into<Vec<u8>>) -> Result<Commit> {
        let leader = self.leader;
        self.propose_from(leader, command)
    }

    /// Propose a command, asserting `from` is the leader (replication.md §3: all
    /// writes go through the leader).
    pub fn propose_from(&mut self, from: NodeId, command: impl Into<Vec<u8>>) -> Result<Commit> {
        if from != self.leader {
            return Err(Error::NotLeader {
                vp: self.vp,
                node: from,
                leader: self.leader,
            });
        }
        if !self.replica(from)?.alive {
            return Err(Error::LeaderDown { node: from });
        }
        let term = self.term;
        let command = command.into();

        // The leader appends and locally fsyncs before shipping.
        let index = self.replica_mut(from)?.log.append(term, command.clone());

        // Ship the entry to every live follower; count acknowledgements.
        let mut acks = 1;
        for r in self.replicas.iter_mut() {
            if r.node != from && r.alive {
                r.log.append(term, command.clone());
                acks += 1;
            }
        }

        if acks >= self.quorum {
            self.commit_index = index;
            Ok(Commit::Committed { index, term, acks })
        } else {
            Ok(Commit::Pending { index, term, acks })
        }
    }

    /// Advance every replica's applied index to the committed index, bounded by
    /// what that replica actually holds.
    pub fn apply_all(&mut self) {
        let commit = self.commit_index;
        for r in self.replicas.iter_mut() {
            r.applied_index = commit.min(r.log.last_index());
        }
    }

    /// Advance one replica's applied index as far as it can go; returns it.
    pub fn apply(&mut self, node: NodeId) -> Result<u64> {
        let commit = self.commit_index;
        let r = self.replica_mut(node)?;
        r.applied_index = commit.min(r.log.last_index());
        Ok(r.applied_index)
    }

    /// Mark `node` failed (it stops acking and stops applying).
    pub fn fail(&mut self, node: NodeId) -> Result<()> {
        self.replica_mut(node)?.alive = false;
        Ok(())
    }

    /// Mark `node` alive again (it rejoins behind and must catch up).
    pub fn revive(&mut self, node: NodeId) -> Result<()> {
        self.replica_mut(node)?.alive = true;
        Ok(())
    }

    /// Model the **outcome** of a Raft election (replication.md §7).
    ///
    /// Raft's log-up-to-date rule means only the live replica with the most
    /// up-to-date log can win; this picks it deterministically (`(term, index,
    /// node)` descends) and bumps the term. The election *algorithm* is delegated
    /// to the established library — this harness only records the result.
    pub fn elect_successor(&mut self) -> Option<NodeId> {
        let winner = self
            .replicas
            .iter()
            .filter(|r| r.alive)
            .max_by_key(|r| (r.log.last_term(), r.log.last_index(), r.node.get()))
            .map(|r| r.node);
        if let Some(node) = winner {
            self.leader = node;
            self.term += 1;
        }
        winner
    }

    /// Decide how `node` catches up to the leader (replication.md §5, §8).
    pub fn catch_up(&self, node: NodeId) -> Result<CatchUp> {
        let follower = self.replica(node)?;
        let leader_log = &self.replica(self.leader)?.log;
        let next = follower.log.last_index() + 1;
        if next > leader_log.last_index() || leader_log.contains(next) {
            return Ok(CatchUp::Incremental { from_index: next });
        }
        Ok(CatchUp::Snapshot {
            at_index: leader_log.snapshot_index(),
        })
    }

    /// Apply a full snapshot to `node`, after which it resumes incremental
    /// catch-up (replication.md §5, §8 step 3).
    pub fn install_snapshot(&mut self, node: NodeId) -> Result<()> {
        if node == self.leader {
            return Ok(());
        }
        let leader_log = self.replica(self.leader)?.log.clone();
        let snapshot_index = leader_log.snapshot_index();
        let r = self.replica_mut(node)?;
        r.log = leader_log;
        r.applied_index = snapshot_index;
        Ok(())
    }

    /// Ship the leader's retained entries that `node` is missing — the
    /// incremental branch of catch-up (replication.md §4 AppendEntries / §8 step
    /// 2). Returns the follower's new last index.
    ///
    /// The harness assumes no log divergence (a follower's suffix is never
    /// overwritten); resolving a divergent suffix is part of the consensus
    /// algorithm delegated to the Raft library (see the module honesty boundary).
    pub fn ship_incremental(&mut self, node: NodeId) -> Result<u64> {
        if node == self.leader {
            return Ok(self.replica(node)?.log.last_index());
        }
        let next = self.replica(node)?.log.last_index() + 1;
        let entries = self.replica(self.leader)?.log.entries_from(next);
        let r = self.replica_mut(node)?;
        for entry in entries {
            r.log.append(entry.term, entry.command);
        }
        Ok(r.log.last_index())
    }

    /// Compact the group's log up to `upto` (replication.md §5).
    ///
    /// Only committed entries may be discarded, so `upto` must not exceed the
    /// committed index. A replica only compacts the prefix it actually holds.
    pub fn compact(&mut self, upto: u64) -> Result<()> {
        if upto > self.commit_index {
            return Err(Error::CompactBeyondCommit {
                vp: self.vp,
                upto,
                commit_index: self.commit_index,
            });
        }
        for r in self.replicas.iter_mut() {
            if r.log.last_index() >= upto {
                r.log.compact(upto)?;
            }
        }
        Ok(())
    }

    /// Serve a bounded-stale follower read from `node` (replication.md §4, §13).
    ///
    /// The result reports the lag explicitly; callers must not present it as
    /// fresh.
    pub fn follower_read(&self, node: NodeId) -> Result<FollowerRead> {
        let r = self.replica(node)?;
        Ok(FollowerRead {
            vp: self.vp,
            node,
            commit_index: r.applied_index,
            lag: self.commit_index.saturating_sub(r.applied_index),
        })
    }

    /// The opaque command stored at `index` on `node`, for durability checks.
    pub fn command_at(&self, node: NodeId, index: u64) -> Result<&[u8]> {
        Ok(self.replica(node)?.log.entry(index)?.command.as_slice())
    }

    fn replica(&self, node: NodeId) -> Result<&Replica> {
        self.replicas
            .iter()
            .find(|r| r.node == node)
            .ok_or(Error::UnknownNode { node })
    }

    fn replica_mut(&mut self, node: NodeId) -> Result<&mut Replica> {
        self.replicas
            .iter_mut()
            .find(|r| r.node == node)
            .ok_or(Error::UnknownNode { node })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(n: u64) -> Vec<(NodeId, FailureDomain)> {
        (0..n)
            .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
            .collect()
    }

    fn rf3() -> ReplicaGroup {
        ReplicaGroup::new(VpId(7), &members(3), NodeId::new(0)).unwrap()
    }

    #[test]
    fn construction_validates_membership() {
        assert!(matches!(
            ReplicaGroup::new(VpId(0), &[], NodeId::new(0)),
            Err(Error::ZeroReplicationFactor)
        ));
        assert!(matches!(
            ReplicaGroup::new(
                VpId(0),
                &[
                    (NodeId::new(1), FailureDomain::new(0)),
                    (NodeId::new(1), FailureDomain::new(1))
                ],
                NodeId::new(1)
            ),
            Err(Error::DuplicateNode { .. })
        ));
        assert!(matches!(
            ReplicaGroup::new(VpId(0), &members(3), NodeId::new(9)),
            Err(Error::UnknownNode { .. })
        ));
        let g = rf3();
        assert_eq!(g.quorum(), 2);
        assert_eq!(g.replication_factor(), 3);
        assert_eq!(g.leader(), NodeId::new(0));
        assert!(g.spans_distinct_domains());
    }

    #[test]
    fn a_quorum_write_commits_and_is_durable_after_one_loss() {
        let mut g = rf3();
        let c = g.propose(b"a").unwrap();
        assert!(c.is_committed());
        assert_eq!(c.index(), 1);
        assert_eq!(g.commit_index(), 1);

        // Losing one follower does not lose the committed entry.
        g.fail(NodeId::new(2)).unwrap();
        let c = g.propose(b"b").unwrap();
        assert_eq!(
            c,
            Commit::Committed {
                index: 2,
                term: 1,
                acks: 2
            }
        );
        g.apply_all();
        assert_eq!(g.command_at(NodeId::new(0), 2).unwrap(), b"b");
        assert_eq!(g.command_at(NodeId::new(1), 2).unwrap(), b"b");
    }

    #[test]
    fn below_quorum_is_pending_not_durable() {
        let mut g = rf3();
        g.propose(b"a").unwrap();
        g.apply_all();
        g.fail(NodeId::new(1)).unwrap();
        g.fail(NodeId::new(2)).unwrap();
        let c = g.propose(b"lost").unwrap();
        assert_eq!(
            c,
            Commit::Pending {
                index: 2,
                term: 1,
                acks: 1
            }
        );
        // The committed index did not advance.
        assert_eq!(g.commit_index(), 1);
    }

    #[test]
    fn writes_must_go_through_the_leader() {
        let mut g = rf3();
        assert!(matches!(
            g.propose_from(NodeId::new(1), b"x"),
            Err(Error::NotLeader { .. })
        ));
        g.fail(NodeId::new(0)).unwrap();
        assert!(matches!(
            g.propose(b"x"),
            Err(Error::LeaderDown { node: _ })
        ));
    }

    #[test]
    fn leader_failure_elects_successor_without_losing_committed_data() {
        let mut g = rf3();
        for i in 0..5u8 {
            g.propose([i]).unwrap();
        }
        g.apply_all();
        let committed = g.commit_index();
        assert_eq!(committed, 5);

        // Lose the leader; a successor is elected and the committed prefix holds.
        g.fail(NodeId::new(0)).unwrap();
        let new_leader = g.elect_successor().unwrap();
        assert_ne!(new_leader, NodeId::new(0));
        assert_eq!(g.term(), 2);
        assert_eq!(g.commit_index(), committed);
        assert_eq!(g.command_at(new_leader, 5).unwrap(), &[4u8]);

        // Writes resume under the new leader.
        let c = g.propose(b"after").unwrap();
        assert!(c.is_committed());
        assert_eq!(c.index(), 6);
    }

    #[test]
    fn far_behind_replica_catches_up_by_snapshot_then_incremental() {
        let mut g = rf3();
        // Bring all three up to index 3.
        for i in 0..3u8 {
            g.propose([i]).unwrap();
        }
        g.apply_all();

        // Node 2 misses everything after that and the log is compacted past it.
        g.fail(NodeId::new(2)).unwrap();
        for i in 3..6u8 {
            g.propose([i]).unwrap();
        }
        g.apply_all();
        assert_eq!(g.commit_index(), 6);
        g.compact(6).unwrap();

        // Node 2 needs index 4, but the leader's log now starts at 7.
        g.revive(NodeId::new(2)).unwrap();
        assert_eq!(
            g.catch_up(NodeId::new(2)).unwrap(),
            CatchUp::Snapshot { at_index: 6 }
        );
        g.install_snapshot(NodeId::new(2)).unwrap();

        // The snapshot landed it at index 6; a new entry arrives while it is
        // momentarily behind, and that gap is closed by *incremental* shipping.
        g.fail(NodeId::new(2)).unwrap();
        let c = g.propose(b"tail").unwrap();
        assert_eq!(c.index(), 7);
        g.apply_all();
        g.revive(NodeId::new(2)).unwrap();
        assert_eq!(
            g.catch_up(NodeId::new(2)).unwrap(),
            CatchUp::Incremental { from_index: 7 }
        );
        assert_eq!(g.ship_incremental(NodeId::new(2)).unwrap(), 7);
        assert_eq!(g.command_at(NodeId::new(2), 7).unwrap(), b"tail");
        // Now fully caught up: nothing left to ship.
        assert_eq!(
            g.catch_up(NodeId::new(2)).unwrap(),
            CatchUp::Incremental { from_index: 8 }
        );
    }

    #[test]
    fn compact_rejects_beyond_commit() {
        let mut g = rf3();
        g.propose(b"a").unwrap();
        assert!(matches!(
            g.compact(5),
            Err(Error::CompactBeyondCommit { .. })
        ));
        g.compact(1).unwrap();
    }

    #[test]
    fn follower_read_reports_lag() {
        let mut g = rf3();
        for i in 0..4u8 {
            g.propose([i]).unwrap();
        }
        // Only the leader and node 1 have applied; node 2 trails.
        g.apply(NodeId::new(0)).unwrap();
        g.apply(NodeId::new(1)).unwrap();
        let read = g.follower_read(NodeId::new(2)).unwrap();
        assert_eq!(read.commit_index, 0);
        assert_eq!(read.lag, 4);
        assert_eq!(read.node, NodeId::new(2));
    }

    #[test]
    fn election_needs_a_live_replica() {
        let mut g = rf3();
        for n in 0..3 {
            g.fail(NodeId::new(n)).unwrap();
        }
        assert_eq!(g.elect_successor(), None);
    }
}
