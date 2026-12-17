//! Real per-partition Raft groups (P1.5d), driven by an **established consensus
//! library** — the `raft` crate (`etcd-io/raft`, a.k.a. raft-rs), the synchronous
//! state machine behind TiKV.
//!
//! This module *replaces the M8 simulator* ([`crate::group`]) for the real data
//! path. It never implements Raft itself (replication.md §10): every term,
//! election, log-replication, and membership decision is made by the library, and
//! this module only *drives* it (feed `Ready`s, persist to storage, route
//! messages, apply committed entries) and *observes* the result.
//!
//! [`RaftGroup`] owns one partition's group — a set of replicas, each a
//! `raft::RawNode<MemStorage>` — and drives them **synchronously and
//! deterministically**: there is no async runtime and no wall-clock timing on the
//! path (ADR-008). Messages are routed in-process, so a scenario replays
//! identically every run.
//!
//! It provides exactly the Phase 1 requirements (PLAN.md §20.9):
//!
//! * **per-partition Raft groups** — one independent group per partition;
//! * **leader-based writes** — [`RaftGroup::propose`] only accepts writes on the
//!   elected leader, and [`RaftGroup::propose_on`] rejects a non-leader;
//! * **quorum writes** — a write is [`Commit::Committed`] only once a majority
//!   acknowledged it; below quorum it honestly stays [`Commit::Pending`];
//! * **follower reads with reported lag** — [`RaftGroup::follower_read`] reports
//!   the serving replica's applied index and its lag behind the commit index;
//! * **log compaction + snapshot transfer** — [`RaftGroup::compact`] discards the
//!   applied prefix and a displaced replica catches up by a leader-shipped
//!   snapshot ([`RaftGroup::add_node`]);
//! * **membership change** — [`RaftGroup::add_node`] / [`RaftGroup::remove_node`]
//!   propose and apply a configuration change.
//!
//! ## Scope boundary
//!
//! `MemStorage` is an in-memory `Storage`: it holds the Raft *log* and hard
//! state, not the replicated state machine's data. This module keeps the applied
//! commands in memory too. Wiring the log to the durable WAL and snapshotting the
//! real engine is the cluster/server integration, not this feasibility module.
//! There are still **no distributed transactions** (ADR-005), and the colocated
//! single-partition write path is untouched (it remains the fast path).

use std::collections::{BTreeMap, BTreeSet};

use protobuf::Message as PbMessage;
use raft::prelude::*;
use raft::storage::MemStorage;
use raft::StateRole;
use slog::{o, Discard, Logger};

use redunt_partition::{NodeId, VpId};

use crate::error::{Error, Result};
use crate::group::{Commit, FailureDomain};
use crate::read::FollowerRead;

/// One replica of a partition's Raft group: the library's state machine plus the
/// placement metadata the group tracks for it.
struct Replica {
    raw: RawNode<MemStorage>,
    domain: FailureDomain,
}

/// A committed entry extracted while draining a replica's `Ready`, to be recorded
/// in the applied state machine once the borrow of the replica is released.
struct Applied {
    index: u64,
    /// The command bytes for a normal entry; `None` for a leader's empty no-op
    /// entry and for configuration-change entries.
    command: Option<Vec<u8>>,
}

/// A single partition's **real** Raft group (per-partition consensus), driven by
/// the `etcd-io/raft` state machine.
///
/// The group is fully synchronous: [`RaftGroup::propose`] appends, replicates,
/// commits, and applies before returning. Replicas can be failed
/// ([`RaftGroup::fail`]) and a successor elected ([`RaftGroup::campaign`]) to
/// model failover.
pub struct RaftGroup {
    vp: VpId,
    logger: Logger,
    nodes: BTreeMap<u64, Replica>,
    failed: BTreeSet<u64>,
    /// The applied state machine: log index -> committed command bytes. Shared
    /// across replicas because they apply the same committed sequence.
    applied: BTreeMap<u64, Vec<u8>>,
}

impl RaftGroup {
    /// Form a group for `vp` from `(node, failure domain)` members and elect a
    /// leader.
    ///
    /// Every member is initialized with the same voter set, so the group forms
    /// without a bootstrap snapshot. Node ids must be non-zero (the Raft protocol
    /// reserves `0`) and distinct; the lowest id campaigns first, deterministically.
    pub fn bootstrap(vp: VpId, members: &[(NodeId, FailureDomain)]) -> Result<Self> {
        if members.is_empty() {
            return Err(Error::ZeroReplicationFactor);
        }
        let mut seen = BTreeSet::new();
        for (node, _) in members {
            if node.get() == 0 {
                return Err(Error::ZeroNodeId);
            }
            if !seen.insert(node.get()) {
                return Err(Error::DuplicateNode { node: *node });
            }
        }

        let voters: Vec<u64> = members.iter().map(|(n, _)| n.get()).collect();
        let learner_ids: Vec<u64> = Vec::new();
        let logger = Logger::root(Discard, o!());

        let mut nodes = BTreeMap::new();
        for (node, domain) in members {
            let storage = MemStorage::new_with_conf_state((voters.clone(), learner_ids.clone()));
            let raw = RawNode::new(&Self::config(node.get()), storage, &logger)
                .map_err(Error::Consensus)?;
            nodes.insert(
                node.get(),
                Replica {
                    raw,
                    domain: *domain,
                },
            );
        }

        let mut group = Self {
            vp,
            logger,
            nodes,
            failed: BTreeSet::new(),
            applied: BTreeMap::new(),
        };
        if let Some(&first) = group.nodes.keys().next() {
            group.force_campaign(first)?;
        }
        Ok(group)
    }

    /// The partition this group replicates.
    pub fn vp(&self) -> VpId {
        self.vp
    }

    /// The member node ids, ascending.
    pub fn members(&self) -> Vec<NodeId> {
        self.nodes.keys().map(|id| NodeId::new(*id)).collect()
    }

    /// The current leader, if a **live** replica is in the leader role.
    ///
    /// A failed replica keeps the leader role in the library until it observes a
    /// newer term, so failed nodes are excluded.
    pub fn leader(&self) -> Option<NodeId> {
        self.nodes
            .iter()
            .find(|(id, r)| !self.failed.contains(id) && r.raw.raft.state == StateRole::Leader)
            .map(|(id, _)| NodeId::new(*id))
    }

    /// The current Raft term (the highest known across the group).
    pub fn term(&self) -> u64 {
        self.nodes
            .values()
            .map(|r| r.raw.raft.term)
            .max()
            .unwrap_or(0)
    }

    /// The group's commit index (the highest index any replica knows committed).
    pub fn commit_index(&self) -> u64 {
        self.nodes
            .values()
            .map(|r| r.raw.raft.raft_log.committed)
            .max()
            .unwrap_or(0)
    }

    /// The applied index of one replica — what a follower read from it can serve.
    ///
    /// This is the library's own applied pointer, so it advances correctly both
    /// by log replay **and** by applying a leader-shipped snapshot.
    pub fn applied_index(&self, node: NodeId) -> Result<u64> {
        self.nodes
            .get(&node.get())
            .map(|r| r.raw.raft.raft_log.applied())
            .ok_or(Error::UnknownNode { node })
    }

    /// The committed command bytes at `index`, if a normal entry was applied there.
    pub fn command_at(&self, index: u64) -> Option<&[u8]> {
        self.applied.get(&index).map(Vec::as_slice)
    }

    /// The current cluster membership as the library records it.
    pub fn membership(&self) -> ConfState {
        self.leader()
            .or_else(|| {
                self.nodes
                    .values()
                    .next()
                    .map(|r| NodeId::new(r.raw.raft.id))
            })
            .and_then(|node| self.conf_state(node.get()).ok())
            .unwrap_or_default()
    }

    /// A failure domain of a member.
    pub fn domain(&self, node: NodeId) -> Result<FailureDomain> {
        self.nodes
            .get(&node.get())
            .map(|r| r.domain)
            .ok_or(Error::UnknownNode { node })
    }

    /// Propose a command through the elected leader (replication.md §3: all
    /// writes go through the leader).
    pub fn propose(&mut self, command: impl Into<Vec<u8>>) -> Result<Commit> {
        let leader = self.leader().ok_or(Error::NoLeader { vp: self.vp })?;
        self.propose_on(leader, command)
    }

    /// Propose a command, asserting `node` is the leader.
    ///
    /// Returns [`Commit::Committed`] only once a quorum acknowledged the entry;
    /// with no quorum it is honestly [`Commit::Pending`] (not durable).
    pub fn propose_on(&mut self, node: NodeId, command: impl Into<Vec<u8>>) -> Result<Commit> {
        let leader = self.leader().ok_or(Error::NoLeader { vp: self.vp })?;
        if node != leader {
            return Err(Error::NotLeader {
                vp: self.vp,
                node,
                leader,
            });
        }
        let data = command.into();
        let (term, index) = {
            let replica = self
                .nodes
                .get_mut(&node.get())
                .ok_or(Error::UnknownNode { node })?;
            replica
                .raw
                .propose(Vec::new(), data)
                .map_err(Error::Consensus)?;
            (
                replica.raw.raft.term,
                replica.raw.raft.raft_log.last_index(),
            )
        };
        self.pump();
        let acks = self.replicas_holding(index);
        if self.commit_index() >= index {
            Ok(Commit::Committed { index, term, acks })
        } else {
            Ok(Commit::Pending { index, term, acks })
        }
    }

    /// Serve a bounded-stale follower read from `node`, reporting its lag.
    pub fn follower_read(&self, node: NodeId) -> Result<FollowerRead> {
        let replica = self
            .nodes
            .get(&node.get())
            .ok_or(Error::UnknownNode { node })?;
        let applied = replica.raw.raft.raft_log.applied();
        let commit = self.commit_index();
        Ok(FollowerRead {
            vp: self.vp,
            node,
            commit_index: applied,
            lag: commit.saturating_sub(applied),
        })
    }

    /// Discard the applied prefix of every replica's log up to `upto`
    /// (replication.md §5).
    ///
    /// Only committed, applied entries are discarded, so `upto` must not exceed
    /// the committed index; a replica only compacts the prefix it has applied. A
    /// replica that later needs a discarded entry is served a snapshot instead.
    pub fn compact(&mut self, upto: u64) -> Result<u64> {
        let commit = self.commit_index();
        if upto > commit {
            return Err(Error::CompactBeyondCommit {
                vp: self.vp,
                upto,
                commit_index: commit,
            });
        }
        for replica in self.nodes.values() {
            let applied = replica.raw.raft.raft_log.applied();
            let target = upto.min(applied);
            if target > 0 {
                let _ = replica.raw.store().wl().compact(target);
            }
        }
        Ok(upto)
    }

    /// Add `node` as a voter (a membership change) and drive it to catch up.
    ///
    /// The joining replica starts with empty storage and learns the cluster state
    /// from the leader — by log replication if the prefix is still retained, or by
    /// a **snapshot** if it was compacted away (replication.md §8). Returns the
    /// resulting membership.
    pub fn add_node(&mut self, node: NodeId, domain: FailureDomain) -> Result<ConfState> {
        if node.get() == 0 {
            return Err(Error::ZeroNodeId);
        }
        if self.nodes.contains_key(&node.get()) {
            return Err(Error::DuplicateNode { node });
        }
        let storage = MemStorage::new();
        let raw = RawNode::new(&Self::config(node.get()), storage, &self.logger)
            .map_err(Error::Consensus)?;
        self.nodes.insert(node.get(), Replica { raw, domain });
        self.conf_change(node.get(), ConfChangeType::AddNode)
    }

    /// Remove `node` from the group (a membership change) and stop tracking it.
    pub fn remove_node(&mut self, node: NodeId) -> Result<ConfState> {
        if !self.nodes.contains_key(&node.get()) {
            return Err(Error::UnknownNode { node });
        }
        let cs = self.conf_change(node.get(), ConfChangeType::RemoveNode)?;
        self.nodes.remove(&node.get());
        self.failed.remove(&node.get());
        Ok(cs)
    }

    /// Mark `node` failed: it neither receives nor sends messages.
    pub fn fail(&mut self, node: NodeId) -> Result<()> {
        if !self.nodes.contains_key(&node.get()) {
            return Err(Error::UnknownNode { node });
        }
        self.failed.insert(node.get());
        Ok(())
    }

    /// Mark a previously failed `node` alive again.
    pub fn revive(&mut self, node: NodeId) -> Result<()> {
        if !self.nodes.contains_key(&node.get()) {
            return Err(Error::UnknownNode { node });
        }
        self.failed.remove(&node.get());
        Ok(())
    }

    /// Force `node` to campaign (become a candidate) and settle — used to drive a
    /// deterministic failover after the leader fails.
    pub fn campaign(&mut self, node: NodeId) -> Result<()> {
        self.force_campaign(node.get())
    }

    /// Advance the logical clock `times` ticks across the live replicas,
    /// settling after each tick. This is how election and heartbeat timeouts
    /// fire without wall-clock time.
    pub fn tick(&mut self, times: usize) {
        let ids: Vec<u64> = self.nodes.keys().copied().collect();
        for _ in 0..times {
            for id in &ids {
                if self.failed.contains(id) {
                    continue;
                }
                if let Some(replica) = self.nodes.get_mut(id) {
                    replica.raw.tick();
                }
            }
            self.pump();
        }
    }

    // --- internals ---------------------------------------------------------

    fn config(id: u64) -> Config {
        let mut cfg = Config::new(id);
        cfg.election_tick = 10;
        cfg.heartbeat_tick = 3;
        cfg
    }

    fn force_campaign(&mut self, id: u64) -> Result<()> {
        let replica = self.nodes.get_mut(&id).ok_or(Error::UnknownNode {
            node: NodeId::new(id),
        })?;
        replica.raw.campaign().map_err(Error::Consensus)?;
        self.pump();
        Ok(())
    }

    /// Propose a single-member configuration change on the leader and settle.
    fn conf_change(&mut self, target: u64, ty: ConfChangeType) -> Result<ConfState> {
        let leader = self.leader().ok_or(Error::NoLeader { vp: self.vp })?;
        let mut single = ConfChangeSingle::default();
        single.set_node_id(target);
        single.set_change_type(ty);
        let mut cc = ConfChangeV2::default();
        cc.mut_changes().push(single);
        {
            let replica = self
                .nodes
                .get_mut(&leader.get())
                .ok_or(Error::UnknownNode { node: leader })?;
            replica
                .raw
                .propose_conf_change(Vec::new(), cc)
                .map_err(Error::Consensus)?;
        }
        self.pump();
        self.conf_state(leader.get())
    }

    fn conf_state(&self, id: u64) -> Result<ConfState> {
        let replica = self.nodes.get(&id).ok_or(Error::UnknownNode {
            node: NodeId::new(id),
        })?;
        Ok(replica
            .raw
            .store()
            .initial_state()
            .map_err(Error::Consensus)?
            .conf_state)
    }

    fn replicas_holding(&self, index: u64) -> usize {
        self.nodes
            .values()
            .filter(|r| r.raw.raft.raft_log.last_index() >= index)
            .count()
    }

    /// Deliver every pending message and process every replica's `Ready` until the
    /// group is quiet, then propagate the latest commit index with a heartbeat.
    ///
    /// Identical to how a real cluster commits: the leader learns a quorum has
    /// acknowledged an entry, and the followers learn the commit index on the next
    /// heartbeat.
    fn pump(&mut self) {
        self.drain();
        if let Some(leader) = self.leader() {
            if let Some(replica) = self.nodes.get_mut(&leader.get()) {
                replica.raw.ping();
            }
            self.drain();
        }
    }

    /// Process readies and route messages until no replica has outstanding work.
    fn drain(&mut self) {
        loop {
            let mut outbox: Vec<Message> = Vec::new();
            let ids: Vec<u64> = self.nodes.keys().copied().collect();
            for id in ids {
                if self.failed.contains(&id) {
                    continue;
                }
                self.process_ready(id, &mut outbox);
            }
            if outbox.is_empty() {
                break;
            }
            for msg in outbox {
                self.deliver(msg);
            }
        }
    }

    fn deliver(&mut self, msg: Message) {
        if self.failed.contains(&msg.to) || self.failed.contains(&msg.from) {
            return;
        }
        if let Some(replica) = self.nodes.get_mut(&msg.to) {
            // Errors here are expected — e.g. a response from a peer that a
            // membership change has already removed; the library re-drives as
            // needed, so the message is simply dropped.
            let _ = replica.raw.step(msg);
        }
    }

    /// Drain one replica's `Ready` stream: send messages, apply a snapshot, apply
    /// committed entries, persist the log and hard state, then advance.
    fn process_ready(&mut self, id: u64, outbox: &mut Vec<Message>) {
        let mut replica = match self.nodes.remove(&id) {
            Some(replica) => replica,
            None => return,
        };
        let store = replica.raw.store().clone();
        let mut applied: Vec<Applied> = Vec::new();

        while replica.raw.has_ready() {
            let mut ready = replica.raw.ready();
            outbox.extend(ready.take_messages());

            // Apply an inbound snapshot before advancing (advance stabilises it).
            if !ready.snapshot().is_empty() {
                let _ = store.wl().apply_snapshot(ready.snapshot().clone());
            }

            let committed = ready.take_committed_entries();
            Self::apply_committed(&mut replica.raw, &store, committed, &mut applied);

            if !ready.entries().is_empty() {
                let _ = store.wl().append(ready.entries());
            }
            if let Some(hs) = ready.hs() {
                store.wl().set_hardstate(hs.clone());
            }
            outbox.extend(ready.take_persisted_messages());

            let mut light = replica.raw.advance(ready);
            if let Some(commit) = light.commit_index() {
                store.wl().mut_hard_state().set_commit(commit);
            }
            outbox.extend(light.take_messages());
            let committed = light.take_committed_entries();
            Self::apply_committed(&mut replica.raw, &store, committed, &mut applied);

            replica.raw.advance_apply();
        }

        self.nodes.insert(id, replica);

        for entry in applied {
            if let Some(command) = entry.command {
                self.applied.insert(entry.index, command);
            }
        }
    }

    /// Apply committed entries: configuration changes are made effective on the
    /// replica (updating its membership), normal commands are collected for the
    /// applied state machine.
    fn apply_committed(
        raft: &mut RawNode<MemStorage>,
        store: &MemStorage,
        entries: Vec<Entry>,
        applied: &mut Vec<Applied>,
    ) {
        for entry in entries {
            let index = entry.get_index();
            match entry.get_entry_type() {
                EntryType::EntryConfChange => {
                    let mut cc = ConfChange::default();
                    if cc.merge_from_bytes(&entry.data).is_ok() {
                        if let Ok(cs) = raft.apply_conf_change(&cc) {
                            store.wl().set_conf_state(cs);
                        }
                    }
                    applied.push(Applied {
                        index,
                        command: None,
                    });
                }
                EntryType::EntryConfChangeV2 => {
                    let mut cc = ConfChangeV2::default();
                    if cc.merge_from_bytes(&entry.data).is_ok() {
                        if let Ok(cs) = raft.apply_conf_change(&cc) {
                            store.wl().set_conf_state(cs);
                        }
                    }
                    applied.push(Applied {
                        index,
                        command: None,
                    });
                }
                EntryType::EntryNormal => {
                    let command = if entry.data.is_empty() {
                        None
                    } else {
                        Some(entry.data.to_vec())
                    };
                    applied.push(Applied { index, command });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(n: u64) -> Vec<(NodeId, FailureDomain)> {
        (1..=n)
            .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
            .collect()
    }

    fn rf3() -> RaftGroup {
        RaftGroup::bootstrap(VpId(7), &members(3)).unwrap()
    }

    #[test]
    fn bootstrap_elects_a_leader_and_forms_the_group() {
        let g = rf3();
        assert_eq!(g.leader(), Some(NodeId::new(1)));
        assert_eq!(
            g.members(),
            vec![NodeId::new(1), NodeId::new(2), NodeId::new(3)]
        );
        assert_eq!(g.membership().voters.len(), 3);
        assert_eq!(g.domain(NodeId::new(2)).unwrap(), FailureDomain::new(2));
    }

    #[test]
    fn bootstrap_rejects_zero_and_duplicate_ids() {
        assert!(matches!(
            RaftGroup::bootstrap(VpId(0), &[]),
            Err(Error::ZeroReplicationFactor)
        ));
        assert!(matches!(
            RaftGroup::bootstrap(VpId(0), &[(NodeId::new(0), FailureDomain::new(0))]),
            Err(Error::ZeroNodeId)
        ));
        assert!(matches!(
            RaftGroup::bootstrap(
                VpId(0),
                &[
                    (NodeId::new(1), FailureDomain::new(0)),
                    (NodeId::new(1), FailureDomain::new(1)),
                ]
            ),
            Err(Error::DuplicateNode { .. })
        ));
    }

    #[test]
    fn a_leader_based_quorum_write_commits_and_replicates() {
        let mut g = rf3();
        let c = g.propose(b"a").unwrap();
        assert!(c.is_committed());
        let index = c.index();
        assert_eq!(g.command_at(index).unwrap(), b"a");
        // Every live replica has applied the committed entry.
        for node in [NodeId::new(1), NodeId::new(2), NodeId::new(3)] {
            assert_eq!(g.applied_index(node).unwrap(), g.commit_index());
        }
    }

    #[test]
    fn writes_go_through_the_leader_only() {
        let mut g = rf3();
        assert!(matches!(
            g.propose_on(NodeId::new(2), b"x"),
            Err(Error::NotLeader { .. })
        ));
    }

    #[test]
    fn a_write_below_quorum_is_pending_not_durable() {
        let mut g = rf3();
        let committed_before = g.commit_index();
        g.fail(NodeId::new(2)).unwrap();
        g.fail(NodeId::new(3)).unwrap();
        let c = g.propose(b"lost").unwrap();
        assert!(matches!(c, Commit::Pending { .. }));
        assert!(!c.is_committed());
        assert_eq!(g.commit_index(), committed_before);
    }

    #[test]
    fn a_follower_read_reports_its_lag() {
        let mut g = rf3();
        g.fail(NodeId::new(3)).unwrap();
        for i in 0..3u8 {
            g.propose([i]).unwrap();
        }
        g.revive(NodeId::new(3)).unwrap();
        let read = g.follower_read(NodeId::new(3)).unwrap();
        assert_eq!(read.vp, VpId(7));
        assert_eq!(read.node, NodeId::new(3));
        assert_eq!(read.commit_index, g.applied_index(NodeId::new(3)).unwrap());
        assert!(read.lag > 0);
    }

    #[test]
    fn a_failed_leader_is_replaced_without_losing_committed_data() {
        let mut g = rf3();
        for i in 0..3u8 {
            g.propose([i]).unwrap();
        }
        let committed = g.commit_index();
        assert_eq!(g.command_at(committed).unwrap(), &[2u8]);

        // Fail the leader and elect a successor; committed data survives.
        g.fail(NodeId::new(1)).unwrap();
        g.campaign(NodeId::new(2)).unwrap();
        let leader = g.leader().unwrap();
        assert_ne!(leader, NodeId::new(1));
        assert!(g.commit_index() >= committed);
        assert_eq!(g.command_at(committed).unwrap(), &[2u8]);

        // Writes resume under the new leader.
        let c = g.propose(b"after").unwrap();
        assert!(c.is_committed());
    }

    #[test]
    fn a_displaced_replica_catches_up_by_snapshot() {
        let mut g = rf3();
        g.propose(b"a").unwrap();

        // Let one replica fall behind, then keep committing without it.
        g.fail(NodeId::new(3)).unwrap();
        g.propose(b"b").unwrap();
        g.propose(b"c").unwrap();
        let commit = g.commit_index();
        // Discard the applied prefix; the follower now needs entries the leader
        // no longer retains.
        g.compact(commit).unwrap();

        // The revived follower cannot be caught up incrementally, so the leader
        // ships a snapshot; the follower then reaches the committed index.
        g.revive(NodeId::new(3)).unwrap();
        let c = g.propose(b"tail").unwrap();
        assert!(c.is_committed());
        assert_eq!(g.applied_index(NodeId::new(3)).unwrap(), g.commit_index());
        assert_eq!(g.command_at(g.commit_index()).unwrap(), b"tail");
    }

    #[test]
    fn membership_change_adds_then_removes_a_voter() {
        let mut g = rf3();
        g.propose(b"x").unwrap();

        let cs = g.add_node(NodeId::new(4), FailureDomain::new(4)).unwrap();
        assert_eq!(cs.voters.len(), 4);
        assert_eq!(g.members().len(), 4);

        let cs = g.remove_node(NodeId::new(4)).unwrap();
        assert_eq!(cs.voters.len(), 3);
        assert!(!cs.voters.contains(&4));
        assert_eq!(g.members().len(), 3);

        // The reconfigured group still commits.
        let c = g.propose(b"y").unwrap();
        assert!(c.is_committed());
    }

    #[test]
    fn compaction_beyond_the_commit_index_is_rejected() {
        let mut g = rf3();
        g.propose(b"a").unwrap();
        assert!(matches!(
            g.compact(g.commit_index() + 5),
            Err(Error::CompactBeyondCommit { .. })
        ));
        let upto = g.commit_index();
        assert_eq!(g.compact(upto).unwrap(), upto);
    }
}
