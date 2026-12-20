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
//! `raft::RawNode<S>` — and drives them **synchronously and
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
//! ## Storage backends (P2.1.3)
//!
//! The group is generic over [`MutableStorage`]. Two backends exist:
//!
//! * [`MemStorage`] — the in-memory feasibility path, used by
//!   [`RaftGroup::bootstrap`] and the isolated tests;
//! * [`RaftStore`] — the **durable** backend, used by
//!   [`RaftGroup::bootstrap_durable`].
//!
//! ## The consensus ↔ application-state ordering contract
//!
//! The order the driver enforces, end to end (`phase-2-raft-persistence.md` §4):
//!
//! ```text
//! propose
//!   → entry appended to the leader's durable log     (fsync before anything depends on it)
//!   → entry replicated; a quorum has it durable      (the library sends AppendEntries only
//!                                                     after the leader fsynced; each follower
//!                                                     fsyncs before its ack)
//!   → commit index advances                          (only then is the entry committed)
//!   → state machine applies the entry                (idempotent — keyed by log index)
//!   → database transaction applies                   (later integration; same rule)
//!   → client acknowledgement                         (only after a durable quorum)
//! ```
//!
//! Every persistence call in the `Ready`-draining path is `?`-propagated: a
//! failed append or state write **aborts the `Ready`** instead of advancing past
//! it, so the driver can never report a commit it did not durably record. The
//! Phase 1 `let _ = …` swallows and the `mut_hard_state()` escape hatch are gone.
//! Application is idempotent because the applied state machine is keyed by log
//! index, and Raft's Log Matching property guarantees a given index+term always
//! carries the same bytes; replaying `(applied, commit]` after a crash is
//! therefore safe.
//!
//! ## Restart and rejoin (P2.1.5)
//!
//! [`RaftGroup::restart`] rebuilds a replica from its durable store, exactly as
//! a process restart does: the in-memory `RawNode` is dropped and re-created over
//! the re-opened [`RaftStore`], which recovers the persisted term, vote, log,
//! commit index, applied watermark, membership, and snapshot. A restarted node
//! returns as a **follower** carrying its recovered term, so it cannot resume a
//! dead leadership or re-use a vote already cast. Its replicated state machine is
//! reconstructed by [`recover_applied`] — the snapshot payload plus the committed
//! log suffix — which is the same `(first_index, committed]` window the library
//! itself replays on startup.
//!
//! ## Scope boundary
//!
//! The durable [`RaftStore`] holds the Raft *log*, hard state, and snapshots; the
//! applied state machine here is still the feasibility module's command map, not
//! `RedbStore`/the `RecordStore` (substituting the real engine is a later,
//! mechanical change *provided* the ordering contract above is respected). The
//! Raft path is **not yet on the server request path**. There are still **no
//! distributed transactions** (ADR-005), and the colocated single-partition write
//! path is untouched (it remains the fast path).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use protobuf::Message as PbMessage;
use raft::prelude::*;
use raft::storage::{GetEntriesContext, MemStorage};
use raft::StateRole;
use slog::{o, Discard, Logger};

use redunt_core::codec::{read_bytes, read_uvarint, write_uvarint};
use redunt_core::fault::{self, FaultPoint};
use redunt_partition::{NodeId, VpId};

use crate::error::{Error, Result};
use crate::group::{Commit, FailureDomain};
use crate::raft_store::{MutableStorage, RaftStore};
use crate::read::FollowerRead;

/// One replica of a partition's Raft group: the library's state machine plus the
/// placement metadata the group tracks for it.
struct Replica<S: MutableStorage> {
    raw: RawNode<S>,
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
/// the `etcd-io/raft` state machine over a [`MutableStorage`] backend.
///
/// The group is fully synchronous: [`RaftGroup::propose`] appends, replicates,
/// commits, and applies before returning. Replicas can be failed
/// ([`RaftGroup::fail`]) and a successor elected ([`RaftGroup::campaign`]) to
/// model failover.
///
/// The `S` parameter defaults to [`MemStorage`], so `RaftGroup` in type position
/// means `RaftGroup<MemStorage>` (the in-memory path).
pub struct RaftGroup<S: MutableStorage = MemStorage> {
    vp: VpId,
    logger: Logger,
    /// The durable root when the backend is on disk, or `None` for the
    /// in-memory backend. Used to create a rejoining member's store
    /// ([`RaftGroup::add_node`]).
    root: Option<PathBuf>,
    nodes: BTreeMap<u64, Replica<S>>,
    failed: BTreeSet<u64>,
    /// The applied state machine: log index -> committed command bytes. Shared
    /// across replicas because they apply the same committed sequence.
    applied: BTreeMap<u64, Vec<u8>>,
}

impl<S: MutableStorage> RaftGroup<S> {
    /// Form a group for `vp` from `(node, failure domain)` members over backend
    /// `S` and elect a leader.
    ///
    /// Every member is initialized with the same voter set, so the group forms
    /// without a bootstrap snapshot. Node ids must be non-zero (the Raft protocol
    /// reserves `0`) and distinct; the lowest id campaigns first, deterministically.
    fn form(vp: VpId, members: &[(NodeId, FailureDomain)], root: Option<PathBuf>) -> Result<Self> {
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
        let learners: Vec<u64> = Vec::new();
        let conf = ConfState {
            voters,
            learners,
            ..Default::default()
        };
        let logger = Logger::root(Discard, o!());

        let mut nodes = BTreeMap::new();
        for (node, domain) in members {
            let storage = S::new_member(root.as_deref(), vp, node.get(), &conf)?;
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
            root,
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
    /// Returns [`Commit::Committed`] only once a quorum **durably** acknowledged
    /// the entry; with no quorum, or if persistence fails, it is not reported
    /// committed (the persistence error propagates).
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
        self.pump()?;
        let acks = self.replicas_holding(index);
        // The commit index only advances once a majority has the entry *durably*
        // (each replica fsyncs before it acknowledges, and the driver aborts the
        // `Ready` on any persistence failure), so this is a durable quorum.
        if self.commit_index() >= index {
            // The entry is durably committed and applied; only the client
            // acknowledgement remains (P2.1.7 injection point).
            fault::fire(FaultPoint::BeforeClientAck);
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
                // The snapshot payload is the applied state machine up to the
                // compaction point, so a replica that later needs a discarded
                // entry (or a restarted node) can rebuild the state machine from
                // the snapshot alone rather than replaying the whole log.
                let payload = encode_applied(&self.applied, target);
                replica.raw.store().compact_log(target, payload)?;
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
        // A new member starts uninitialized (empty `ConfState`): it learns the
        // membership from the leader rather than from configuration.
        let storage = S::new_member(
            self.root.as_deref(),
            self.vp,
            node.get(),
            &ConfState::default(),
        )?;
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
    pub fn tick(&mut self, times: usize) -> Result<()> {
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
            self.pump()?;
        }
        Ok(())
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
        self.pump()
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
        self.pump()?;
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
    fn pump(&mut self) -> Result<()> {
        self.drain()?;
        if let Some(leader) = self.leader() {
            if let Some(replica) = self.nodes.get_mut(&leader.get()) {
                replica.raw.ping();
            }
            self.drain()?;
        }
        Ok(())
    }

    /// Process readies and route messages until no replica has outstanding work.
    fn drain(&mut self) -> Result<()> {
        loop {
            let mut outbox: Vec<Message> = Vec::new();
            let ids: Vec<u64> = self.nodes.keys().copied().collect();
            for id in ids {
                if self.failed.contains(&id) {
                    continue;
                }
                self.process_ready(id, &mut outbox)?;
            }
            if outbox.is_empty() {
                break;
            }
            for msg in outbox {
                self.deliver(msg);
            }
        }
        Ok(())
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
    ///
    /// Every persistence call is `?`-propagated. A failure aborts the `Ready`
    /// (the library re-delivers it on the next `ready()`), so the driver never
    /// advances past — or acknowledges — data it did not durably record. The
    /// re-delivered committed entries are re-applied, which is safe because
    /// application is idempotent (`applied` is keyed by log index).
    fn process_ready(&mut self, id: u64, outbox: &mut Vec<Message>) -> Result<()> {
        let mut applied: Vec<Applied> = Vec::new();
        {
            let replica = match self.nodes.get_mut(&id) {
                Some(replica) => replica,
                None => return Ok(()),
            };
            let store = replica.raw.store().clone();

            while replica.raw.has_ready() {
                let mut ready = replica.raw.ready();
                outbox.extend(ready.take_messages());

                // Apply an inbound snapshot before advancing (advance stabilises it).
                if !ready.snapshot().is_empty() {
                    store.apply_snapshot(ready.snapshot().clone())?;
                }

                let committed = ready.take_committed_entries();
                Self::apply_committed(&mut replica.raw, &store, committed, &mut applied)?;

                if !ready.entries().is_empty() {
                    store.append_entries(ready.entries())?;
                }
                if let Some(hs) = ready.hs() {
                    store.save_hard_state(hs)?;
                }
                // The local append and hard state are durable; the messages below
                // (the `AppendEntries` that carry it to followers) are the
                // replication step (P2.1.7 injection point).
                fault::fire(FaultPoint::BeforeReplicate);
                outbox.extend(ready.take_persisted_messages());

                let mut light = replica.raw.advance(ready);
                if let Some(commit) = light.commit_index() {
                    store.save_commit(commit)?;
                }
                outbox.extend(light.take_messages());
                let committed = light.take_committed_entries();
                Self::apply_committed(&mut replica.raw, &store, committed, &mut applied)?;

                replica.raw.advance_apply();
                // Record how far the state machine was advanced. A crash before
                // this write is covered by idempotent replay of `(applied, commit]`.
                store.save_applied(replica.raw.raft.raft_log.applied())?;
            }
            // Committed entries were applied and the applied watermark persisted;
            // the shared applied state has not been updated yet (P2.1.7 point).
            if !applied.is_empty() {
                fault::fire(FaultPoint::AfterApplyEntry);
            }
        }

        for entry in applied {
            if let Some(command) = entry.command {
                // Idempotent: keyed by log index, and Raft's Log Matching property
                // guarantees the same index+term always carries the same bytes.
                self.applied.insert(entry.index, command);
            }
        }
        Ok(())
    }

    /// Apply committed entries: configuration changes are made effective on the
    /// replica (updating its membership), normal commands are collected for the
    /// applied state machine.
    fn apply_committed(
        raft: &mut RawNode<S>,
        store: &S,
        entries: Vec<Entry>,
        applied: &mut Vec<Applied>,
    ) -> Result<()> {
        for entry in entries {
            let index = entry.get_index();
            // The entry is committed; the state machine has not consumed it yet
            // (P2.1.7 injection point).
            fault::fire(FaultPoint::BeforeApplyEntry);
            match entry.get_entry_type() {
                EntryType::EntryConfChange => {
                    let mut cc = ConfChange::default();
                    if cc.merge_from_bytes(&entry.data).is_ok() {
                        if let Ok(cs) = raft.apply_conf_change(&cc) {
                            store.save_conf_state(&cs)?;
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
                            store.save_conf_state(&cs)?;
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
        Ok(())
    }
}

impl RaftGroup<MemStorage> {
    /// Form an **in-memory** group for `vp` and elect a leader.
    ///
    /// This is the feasibility path: the Raft log and hard state live only in
    /// `MemStorage`, so nothing survives a process restart. Use
    /// [`RaftGroup::bootstrap_durable`] for the durable path.
    pub fn bootstrap(vp: VpId, members: &[(NodeId, FailureDomain)]) -> Result<Self> {
        Self::form(vp, members, None)
    }
}

impl RaftGroup<RaftStore> {
    /// Form a **durable** group for `vp`, persisting each replica's log, hard
    /// state, and snapshots under `root` (`phase-2-raft-persistence.md` §3.2).
    pub fn bootstrap_durable(
        vp: VpId,
        members: &[(NodeId, FailureDomain)],
        root: impl AsRef<Path>,
    ) -> Result<Self> {
        Self::form(vp, members, Some(root.as_ref().to_path_buf()))
    }

    /// **Restart** `node` from its durable store, exactly as a process restart
    /// would: the in-memory replica is dropped and rebuilt by re-opening the
    /// node's files, which recovers its persisted term, vote, log, commit,
    /// applied watermark, and snapshot. The replicated state machine is then
    /// reconstructed from the snapshot payload plus the committed log suffix
    /// ([`recover_applied`]) and reconciled with the group's applied map.
    ///
    /// A restarted node comes back as a **follower** with its recovered term, so
    /// it neither resumes a stale leadership nor re-uses a vote it already cast
    /// — stale leadership cannot authorize a write (§5 of the milestone).
    ///
    /// Only the durable backend can restart: the in-memory backend has no state
    /// on disk to recover from.
    pub fn restart(&mut self, node: NodeId) -> Result<()> {
        let id = node.get();
        let domain = self
            .nodes
            .get(&id)
            .map(|r| r.domain)
            .ok_or(Error::UnknownNode { node })?;
        // Re-open the node's durable store (recovering term/vote/log/snapshot).
        let storage =
            RaftStore::new_member(self.root.as_deref(), self.vp, id, &ConfState::default())?;
        let raw = RawNode::new(&Self::config(id), storage.clone(), &self.logger)
            .map_err(Error::Consensus)?;

        // Reconstruct the node's state machine and check it agrees with the
        // group's view wherever the two overlap. A disagreement would mean a
        // restarted node diverged from the committed history — a correctness
        // failure, never silently accepted.
        let recovered = recover_applied(&storage)?;
        for (index, command) in &recovered {
            if let Some(known) = self.applied.get(index) {
                if known != command {
                    return Err(Error::StoreCorrupt {
                        file: "raft.snapshot",
                        reason: format!(
                            "recovered command at index {index} disagrees with the applied state"
                        ),
                    });
                }
            }
        }
        self.nodes.insert(id, Replica { raw, domain });
        self.failed.remove(&id);
        for (index, command) in recovered {
            self.applied.entry(index).or_insert(command);
        }
        Ok(())
    }
}

/// Reconstruct the replicated state machine from a durable store, the way a
/// restarting node does: start from the snapshot payload (the applied state as
/// of `snapshot.index`) and replay every **committed** normal entry after it.
///
/// This mirrors the library's own restart behaviour — on `RawNode::new` the
/// `RaftLog` re-delivers entries in `(first_index, committed]`, where
/// `first_index == snapshot.index + 1` — so the reconstructed map is exactly
/// what the node applies after coming back up. Entries whose entry type is not
/// `EntryNormal` (configuration changes) and the leader's empty no-op are not
/// part of the command map, so they are skipped, matching how the live path
/// fills `applied`.
pub fn recover_applied(store: &RaftStore) -> Result<BTreeMap<u64, Vec<u8>>> {
    // Key the replay window off the *durable* snapshot index: with no snapshot
    // on disk the store synthesizes a metadata-only snapshot at the commit
    // index, which would wrongly collapse the window to nothing.
    let snap_index = store.snapshot_index();
    let mut out = BTreeMap::new();
    if snap_index > 0 {
        let snapshot = store.snapshot(0, 0)?;
        if !snapshot.data.is_empty() {
            out = decode_applied(snapshot.data.as_ref())?;
        }
    }

    let commit = store.hard_state().commit;
    let low = snap_index + 1;
    if commit >= low {
        let entries = store.entries(low, commit + 1, None, GetEntriesContext::empty(false))?;
        for entry in entries {
            if entry.get_entry_type() == EntryType::EntryNormal && !entry.data.is_empty() {
                out.insert(entry.get_index(), entry.data.to_vec());
            }
        }
    }
    Ok(out)
}

/// Version tag for the applied-state snapshot payload. A payload with any other
/// version is rejected as a format error rather than misread.
const APPLIED_SNAPSHOT_VERSION: u32 = 1;

/// Encode the applied state machine — every command at index `<= upto` — as a
/// self-describing, version-tagged snapshot payload.
///
/// Format: `version(u32 le) || count(uvarint) || (index(uvarint) || len(uvarint)
/// || data)*`. The enclosing `raft.snapshot` file is CRC-guarded by the store, so
/// a corrupt payload is caught before this decoder runs.
pub fn encode_applied(applied: &BTreeMap<u64, Vec<u8>>, upto: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&APPLIED_SNAPSHOT_VERSION.to_le_bytes());
    let entries: Vec<(&u64, &Vec<u8>)> = applied.range(..=upto).collect();
    write_uvarint(&mut out, entries.len() as u64);
    for (index, data) in entries {
        write_uvarint(&mut out, *index);
        write_uvarint(&mut out, data.len() as u64);
        out.extend_from_slice(data);
    }
    out
}

/// Decode an applied-state snapshot payload produced by [`encode_applied`].
pub fn decode_applied(bytes: &[u8]) -> Result<BTreeMap<u64, Vec<u8>>> {
    if bytes.len() < 4 {
        return Err(Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: "truncated applied-snapshot header".into(),
        });
    }
    let version = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if version != APPLIED_SNAPSHOT_VERSION {
        return Err(Error::StoreFormat {
            file: "raft.snapshot",
            version: version as u64,
        });
    }
    let mut pos = 4usize;
    let count = read_uvarint(bytes, &mut pos).map_err(applied_codec_err)?;
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let index = read_uvarint(bytes, &mut pos).map_err(applied_codec_err)?;
        let len = read_uvarint(bytes, &mut pos).map_err(applied_codec_err)? as usize;
        let data = read_bytes(bytes, &mut pos, len)
            .map_err(applied_codec_err)?
            .to_vec();
        out.insert(index, data);
    }
    Ok(out)
}

/// Map a codec error from decoding an applied-state snapshot to a store error.
fn applied_codec_err(e: redunt_core::Error) -> Error {
    Error::StoreCorrupt {
        file: "raft.snapshot",
        reason: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    use raft::storage::{GetEntriesContext, RaftState, Storage};

    use crate::raft_store::replica_dir;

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

    #[test]
    fn a_durable_group_commits_and_persists_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = RaftGroup::bootstrap_durable(VpId(7), &members(3), dir.path()).unwrap();
        assert_eq!(g.leader(), Some(NodeId::new(1)));

        let c = g.propose(b"durable").unwrap();
        assert!(c.is_committed());
        let index = c.index();
        assert_eq!(g.command_at(index).unwrap(), b"durable");

        // Every replica's log and state were written under its directory.
        for id in 1..=3u64 {
            let replica = replica_dir(dir.path(), VpId(7), id);
            let log = std::fs::metadata(replica.join("raft.log")).unwrap().len();
            let state = std::fs::metadata(replica.join("raft.state")).unwrap().len();
            // The log holds at least the file header plus frames.
            assert!(log > 16, "node {id} log too small: {log}");
            assert!(state > 0, "node {id} has no durable state");
        }
    }

    thread_local! {
        /// When set, [`FlakyStore::append_entries`] fails. Thread-local so the
        /// failure cannot leak into the other tests, each on its own thread.
        static FAIL_APPENDS: AtomicBool = const { AtomicBool::new(false) };
    }

    /// A delegating store whose `append_entries` can be made to fail on demand,
    /// to prove the driver never advances past — or acknowledges — a write whose
    /// persistence failed.
    #[derive(Clone)]
    struct FlakyStore {
        inner: MemStorage,
    }

    impl Storage for FlakyStore {
        fn initial_state(&self) -> raft::Result<RaftState> {
            self.inner.initial_state()
        }

        fn entries(
            &self,
            low: u64,
            high: u64,
            max_size: impl Into<Option<u64>>,
            context: GetEntriesContext,
        ) -> raft::Result<Vec<Entry>> {
            self.inner.entries(low, high, max_size, context)
        }

        fn term(&self, idx: u64) -> raft::Result<u64> {
            self.inner.term(idx)
        }

        fn first_index(&self) -> raft::Result<u64> {
            self.inner.first_index()
        }

        fn last_index(&self) -> raft::Result<u64> {
            self.inner.last_index()
        }

        fn snapshot(&self, request_index: u64, to: u64) -> raft::Result<Snapshot> {
            self.inner.snapshot(request_index, to)
        }
    }

    impl MutableStorage for FlakyStore {
        fn new_member(
            _root: Option<&Path>,
            _vp: VpId,
            _id: u64,
            initial: &ConfState,
        ) -> Result<Self> {
            Ok(FlakyStore {
                inner: MemStorage::new_member(None, VpId(0), 0, initial)?,
            })
        }

        fn append_entries(&self, entries: &[Entry]) -> Result<()> {
            if FAIL_APPENDS.with(|f| f.load(Ordering::Relaxed)) {
                return Err(Error::StoreCorrupt {
                    file: "raft.log",
                    reason: "injected append failure".into(),
                });
            }
            self.inner.append_entries(entries)
        }

        fn save_hard_state(&self, hs: &HardState) -> Result<()> {
            self.inner.save_hard_state(hs)
        }

        fn save_commit(&self, commit: u64) -> Result<()> {
            self.inner.save_commit(commit)
        }

        fn save_applied(&self, applied: u64) -> Result<()> {
            self.inner.save_applied(applied)
        }

        fn save_conf_state(&self, cs: &ConfState) -> Result<()> {
            self.inner.save_conf_state(cs)
        }

        fn apply_snapshot(&self, snapshot: Snapshot) -> Result<()> {
            self.inner.apply_snapshot(snapshot)
        }

        fn compact_log(&self, index: u64, payload: Vec<u8>) -> Result<()> {
            self.inner.compact_log(index, payload)
        }
    }

    #[test]
    fn a_failed_persistence_is_never_acknowledged() {
        // Form the group while appends succeed, then make them fail: the write
        // must surface the error and must never be reported committed.
        let mut g = RaftGroup::<FlakyStore>::form(VpId(7), &members(3), None).unwrap();
        assert_eq!(g.leader(), Some(NodeId::new(1)));
        let committed_before = g.commit_index();

        FAIL_APPENDS.with(|f| f.store(true, Ordering::Relaxed));
        let result = g.propose(b"unsafe");
        FAIL_APPENDS.with(|f| f.store(false, Ordering::Relaxed));

        assert!(
            matches!(result, Err(Error::StoreCorrupt { .. })),
            "a failed append must surface an error, got {result:?}"
        );
        // Nothing was acknowledged, and the commit index did not advance.
        assert_eq!(g.commit_index(), committed_before);
        assert!(g.command_at(committed_before + 1).is_none());
    }

    #[test]
    fn applied_snapshot_round_trips() {
        let mut applied = BTreeMap::new();
        applied.insert(1u64, b"a".to_vec());
        applied.insert(2u64, b"bb".to_vec());
        applied.insert(3u64, Vec::new());
        let encoded = encode_applied(&applied, 2);
        let decoded = decode_applied(&encoded).unwrap();
        // Only entries up to `upto` are captured.
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(&1).unwrap(), b"a");
        assert_eq!(decoded.get(&2).unwrap(), b"bb");
        assert!(!decoded.contains_key(&3));
    }

    #[test]
    fn applied_snapshot_rejects_a_bad_version_and_truncation() {
        assert!(matches!(
            decode_applied(&[0u8; 3]),
            Err(Error::StoreCorrupt { .. })
        ));
        // A well-formed framing but an unknown version is a format error.
        assert!(matches!(
            decode_applied(&[9, 0, 0, 0, 0]),
            Err(Error::StoreFormat { .. })
        ));
        // A valid header but a truncated entry body is corrupt.
        let mut bad = encode_applied(&BTreeMap::from([(1u64, b"x".to_vec())]), 1);
        bad.pop();
        assert!(matches!(
            decode_applied(&bad),
            Err(Error::StoreCorrupt { .. })
        ));
    }

    #[test]
    fn compaction_persists_the_applied_prefix_into_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = RaftGroup::bootstrap_durable(VpId(7), &members(3), dir.path()).unwrap();
        for i in 0..3u8 {
            assert!(g.propose([i]).unwrap().is_committed());
        }
        let upto = g.commit_index();
        g.compact(upto).unwrap();

        // The snapshot written by compaction carries the applied state machine,
        // so a replica (or a restarted node) can rebuild the state machine from
        // the snapshot alone.
        let store = g.nodes.get(&1).unwrap().raw.store();
        let snapshot = store.snapshot(0, 0).unwrap();
        assert_eq!(snapshot.get_metadata().index, upto);
        let recovered = decode_applied(snapshot.data.as_ref()).unwrap();
        assert_eq!(recovered.get(&upto).unwrap(), &[2u8]);
        assert!(recovered.len() >= 3);
    }

    #[test]
    fn a_durable_displaced_replica_catches_up_by_snapshot_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = RaftGroup::bootstrap_durable(VpId(7), &members(3), dir.path()).unwrap();
        // The leader's election appends an empty no-op at index 1, so `"a"` is
        // not necessarily at index 1; capture its actual index.
        let a_index = g.propose(b"a").unwrap().index();

        // Let one durable replica fall behind, keep committing without it, then
        // discard the prefix it would need — its only route back is a
        // leader-shipped snapshot.
        g.fail(NodeId::new(3)).unwrap();
        g.propose(b"b").unwrap();
        g.propose(b"c").unwrap();
        let commit = g.commit_index();
        g.compact(commit).unwrap();

        // The snapshot the leader will ship carries the applied prefix as a
        // decodable payload (not an empty placeholder).
        let leader = g.leader().unwrap();
        let shipped = g
            .nodes
            .get(&leader.get())
            .unwrap()
            .raw
            .store()
            .snapshot(0, 3)
            .unwrap();
        assert_eq!(shipped.get_metadata().index, commit);
        let carried = decode_applied(shipped.data.as_ref()).unwrap();
        assert_eq!(carried.get(&a_index).unwrap(), b"a");

        // The revived follower installs the snapshot durably and reaches the
        // committed index; its own on-disk snapshot now carries the payload.
        g.revive(NodeId::new(3)).unwrap();
        assert!(g.propose(b"tail").unwrap().is_committed());
        assert_eq!(g.applied_index(NodeId::new(3)).unwrap(), g.commit_index());

        let follower_dir = replica_dir(dir.path(), VpId(7), 3);
        let (store, report) = RaftStore::open(&follower_dir, &ConfState::default()).unwrap();
        assert!(
            report.snapshot_present,
            "the follower never persisted a snapshot"
        );
        assert_eq!(store.snapshot_index(), commit);
        let on_disk = decode_applied(store.snapshot(0, 0).unwrap().data.as_ref()).unwrap();
        assert_eq!(on_disk.get(&a_index).unwrap(), b"a");
    }

    // --- P2.1.5 node restart and rejoin recovery ---------------------------

    fn durable(dir: &Path, n: u64) -> RaftGroup<RaftStore> {
        RaftGroup::bootstrap_durable(VpId(7), &members(n), dir).unwrap()
    }

    fn store_hard_state(g: &RaftGroup<RaftStore>, id: u64) -> HardState {
        g.nodes.get(&id).unwrap().raw.store().hard_state()
    }

    #[test]
    fn a_restarted_follower_reconstructs_the_state_machine() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        for i in 0..3u8 {
            assert!(g.propose([i]).unwrap().is_committed());
        }
        let commit = g.commit_index();
        let applied_before = g.applied.clone();

        g.restart(NodeId::new(2)).unwrap();

        // The reopened store rebuilds exactly the applied map the group holds.
        let recovered = recover_applied(g.nodes.get(&2).unwrap().raw.store()).unwrap();
        assert_eq!(recovered, applied_before);

        // And the node rejoins, catching up to the committed index.
        g.pump().unwrap();
        assert_eq!(g.applied_index(NodeId::new(2)).unwrap(), commit);
    }

    #[test]
    fn a_restarted_leader_does_not_authorize_writes_until_a_new_election() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        let commit = g.propose(b"a").unwrap().index();
        assert_eq!(g.leader(), Some(NodeId::new(1)));

        g.restart(NodeId::new(1)).unwrap();

        // No stale leader: the restarted node is a follower, so the group has no
        // leader and a write is refused rather than authorized by a dead term.
        assert_eq!(g.leader(), None);
        assert!(matches!(g.propose(b"x"), Err(Error::NoLeader { .. })));

        // A successor is elected; the committed entry survives and writes resume.
        g.campaign(NodeId::new(2)).unwrap();
        let leader = g.leader().unwrap();
        assert_ne!(leader, NodeId::new(1));
        assert!(g.commit_index() >= commit);
        assert_eq!(g.command_at(commit).unwrap(), b"a");
        assert!(g.propose(b"b").unwrap().is_committed());
    }

    #[test]
    fn a_restart_recovers_the_persisted_term_and_vote() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        g.propose(b"a").unwrap();
        let before = store_hard_state(&g, 1);
        assert!(before.term > 0);
        assert_eq!(before.vote, 1);

        g.restart(NodeId::new(1)).unwrap();

        // Term and vote are recovered from disk, so a restarted node cannot vote
        // twice in the same term.
        let after = store_hard_state(&g, 1);
        assert_eq!(after.term, before.term);
        assert_eq!(after.vote, before.vote);
    }

    #[test]
    fn multiple_follower_restarts_converge() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 5);
        for i in 0..4u8 {
            g.propose([i]).unwrap();
        }
        g.restart(NodeId::new(2)).unwrap();
        g.restart(NodeId::new(3)).unwrap();

        let commit = g.propose(b"after").unwrap().index();
        for id in 1..=5u64 {
            assert_eq!(
                g.applied_index(NodeId::new(id)).unwrap(),
                commit,
                "node {id} failed to converge"
            );
        }
    }

    #[test]
    fn a_restart_recovers_a_committed_membership_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        g.propose(b"x").unwrap();
        let cs = g.add_node(NodeId::new(4), FailureDomain::new(4)).unwrap();
        assert_eq!(cs.voters.len(), 4);

        g.restart(NodeId::new(1)).unwrap();

        // The recovered node rejoins the *committed* 4-voter configuration, not
        // the stale 3-voter bootstrap configuration.
        let recovered = g
            .nodes
            .get(&1)
            .unwrap()
            .raw
            .store()
            .initial_state()
            .unwrap()
            .conf_state;
        assert_eq!(recovered.voters.len(), 4);
        assert!(recovered.voters.contains(&4));
    }

    #[test]
    fn a_restart_after_compaction_recovers_from_the_snapshot_plus_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        for i in 0..4u8 {
            g.propose([i]).unwrap();
        }
        let upto = g.commit_index();
        g.compact(upto).unwrap();
        for i in 4..6u8 {
            g.propose([i]).unwrap();
        }
        let commit = g.commit_index();
        let applied_before = g.applied.clone();

        g.restart(NodeId::new(2)).unwrap();

        // Recovery starts from the snapshot payload and replays the retained log
        // suffix — the two together equal the full applied map.
        assert!(g.nodes.get(&2).unwrap().raw.store().snapshot_index() >= 1);
        let recovered = recover_applied(g.nodes.get(&2).unwrap().raw.store()).unwrap();
        assert_eq!(recovered, applied_before);
        g.pump().unwrap();
        assert_eq!(g.applied_index(NodeId::new(2)).unwrap(), commit);
    }

    #[test]
    fn a_restart_never_exposes_an_uncommitted_proposal_as_committed() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        let committed = g.propose(b"a").unwrap().index();

        // Isolate the leader so its next proposal cannot reach a quorum.
        g.fail(NodeId::new(2)).unwrap();
        g.fail(NodeId::new(3)).unwrap();
        let pending = g.propose(b"uncommitted").unwrap();
        assert!(matches!(pending, Commit::Pending { .. }));
        let uncommitted_index = pending.index();
        assert!(uncommitted_index > committed);
        assert_eq!(g.commit_index(), committed);

        // The leader restarts: its durable commit index excludes the entry, so
        // recovery never presents the uncommitted proposal as committed.
        g.restart(NodeId::new(1)).unwrap();
        let store = g.nodes.get(&1).unwrap().raw.store();
        assert_eq!(store.hard_state().commit, committed);
        assert!(!recover_applied(store)
            .unwrap()
            .contains_key(&uncommitted_index));
    }

    #[test]
    fn a_restarted_node_reports_its_lag_rather_than_stale_data_as_current() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = durable(dir.path(), 3);
        for i in 0..3u8 {
            g.propose([i]).unwrap();
        }
        let commit_before = g.commit_index();

        // Crash a follower, keep committing while it is down.
        g.fail(NodeId::new(3)).unwrap();
        for i in 3..6u8 {
            g.propose([i]).unwrap();
        }
        let commit_now = g.commit_index();
        assert!(commit_now > commit_before);

        // Restart it: it recovers only what it durably had, so it reports a lag
        // rather than claiming to be current.
        g.restart(NodeId::new(3)).unwrap();
        assert!(g.follower_read(NodeId::new(3)).unwrap().lag > 0);

        // Once it rejoins, its read is current again.
        g.pump().unwrap();
        assert_eq!(g.applied_index(NodeId::new(3)).unwrap(), commit_now);
        assert_eq!(g.follower_read(NodeId::new(3)).unwrap().lag, 0);
    }

    #[test]
    fn recover_applied_rebuilds_the_state_machine_from_a_store_alone() {
        // A direct exercise of `recover_applied`: build a store by hand, give it
        // a snapshot plus a committed suffix, and check the reconstruction.
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = RaftStore::open(dir.path(), &ConfState::default()).unwrap();
        let mut snapshot_entries = BTreeMap::new();
        snapshot_entries.insert(1u64, b"a".to_vec());
        snapshot_entries.insert(2u64, b"b".to_vec());
        let mut snap = Snapshot::default();
        snap.mut_metadata().index = 2;
        snap.mut_metadata().term = 1;
        snap.data = encode_applied(&snapshot_entries, 2).into();
        store.apply_snapshot(snap).unwrap();

        // A committed normal entry after the snapshot, plus a no-op that must be
        // ignored.
        let mut e3 = Entry::default();
        e3.set_index(3);
        e3.term = 1;
        e3.data = b"c".to_vec().into();
        let mut noop = Entry::default();
        noop.set_index(4);
        noop.term = 1;
        store.append_entries(&[e3, noop]).unwrap();
        store
            .save_hard_state(&HardState {
                term: 1,
                commit: 4,
                ..Default::default()
            })
            .unwrap();

        let recovered = recover_applied(&store).unwrap();
        assert_eq!(recovered.len(), 3);
        assert_eq!(recovered.get(&1).unwrap(), b"a");
        assert_eq!(recovered.get(&2).unwrap(), b"b");
        assert_eq!(recovered.get(&3).unwrap(), b"c");
        assert!(!recovered.contains_key(&4));
    }
}
