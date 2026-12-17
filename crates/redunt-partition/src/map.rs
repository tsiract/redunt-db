//! The partition map: the authoritative, epoch-stamped `vp -> owner` table.
//!
//! The map is owned by the control plane and streamed to routers (ADR-007 §5).
//! Two monotonic counters make migration safe against split-brain:
//!
//! * **`ownership_epoch`** — bumped every time a VP changes owner. A write is
//!   accepted only when presented at the VP's *current* epoch.
//! * **`topology_epoch`** — the map's version. A router adopts a map only when it
//!   observes a strictly newer one.
//!
//! A stale owner presenting an epoch `<=` the committed epoch is rejected
//! (fencing token, Kleppmann): this is the guarantee that a paused ex-owner cannot
//! resume writing after ownership has moved.

use crate::error::{Error, Result};
use crate::ids::{NodeId, VpId};
use crate::placement::Rendezvous;

/// The lifecycle state of a virtual partition's ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionState {
    /// Serving writes at its current epoch.
    Active,
    /// Being copied to a new owner; not yet cut over.
    Migrating,
    /// Old owner draining after a completed migration.
    Retiring,
}

/// One row of the partition map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionEntry {
    /// The node that owns (serves) this VP.
    pub owner: NodeId,
    /// The ownership epoch (fencing token) for this VP.
    pub ownership_epoch: u64,
    /// The nodes intended to host this VP's replicas (RF from the map).
    pub replicas: Vec<NodeId>,
    /// The current lifecycle state.
    pub state: PartitionState,
    /// The map `topology_epoch` in force when this entry was last computed.
    pub topology_epoch: u64,
}

/// A fencing token presented with a write: which VP, and at which epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FenceToken {
    /// The virtual partition the write targets.
    pub vp: VpId,
    /// The ownership epoch the writer believes it holds.
    pub epoch: u64,
}

/// A versioned map of virtual partitions to owners.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionMap {
    vp_count: u32,
    topology_epoch: u64,
    entries: Vec<PartitionEntry>,
}

impl PartitionMap {
    /// Compute an initial placement across `nodes` using rendezvous hashing.
    ///
    /// `rf` is the intended replication factor (capped at the node count). The
    /// returned map is at topology epoch 1 and every entry's ownership epoch 1.
    pub fn build(nodes: &[NodeId], vp_count: u32, rf: usize, seed: u64) -> Result<Self> {
        if vp_count == 0 {
            return Err(Error::ZeroVpCount);
        }
        if nodes.is_empty() {
            return Err(Error::NoNodes);
        }
        let placement = Rendezvous::new(seed);
        let mut entries = Vec::with_capacity(vp_count as usize);
        for vp in 0..vp_count {
            let vp = VpId(vp);
            let owner = placement.owner(vp, nodes).ok_or(Error::NoNodes)?;
            entries.push(PartitionEntry {
                owner,
                ownership_epoch: 1,
                replicas: placement.replicas(vp, nodes, rf),
                state: PartitionState::Active,
                topology_epoch: 1,
            });
        }
        Ok(PartitionMap {
            vp_count,
            topology_epoch: 1,
            entries,
        })
    }

    /// Build a map from an explicit, complete per-VP entry list.
    ///
    /// `entries` must contain exactly `vp_count` rows, one per VP in VP-id
    /// order. This is the constructor the control plane's allocator (WS9/M9)
    /// uses: it computes failure-domain-aware replica sets itself and
    /// materialises them here, so routers still read a single epoch-stamped map
    /// rather than a second source of placement truth (ADR-007 §3.5). It is
    /// additive — [`PartitionMap::build`] remains the rendezvous default.
    pub fn from_entries(
        vp_count: u32,
        topology_epoch: u64,
        entries: Vec<PartitionEntry>,
    ) -> Result<Self> {
        if vp_count == 0 {
            return Err(Error::ZeroVpCount);
        }
        if entries.len() != vp_count as usize {
            return Err(Error::EntryCountMismatch {
                entries: entries.len(),
                vp_count,
            });
        }
        Ok(PartitionMap {
            vp_count,
            topology_epoch,
            entries,
        })
    }

    /// The fixed number of virtual partitions.
    pub fn vp_count(&self) -> u32 {
        self.vp_count
    }

    /// The map's topology version.
    pub fn topology_epoch(&self) -> u64 {
        self.topology_epoch
    }

    /// The entry for `vp`, or a typed error when out of range.
    pub fn entry(&self, vp: VpId) -> Result<&PartitionEntry> {
        self.entries.get(vp.0 as usize).ok_or(Error::VpOutOfRange {
            vp,
            vp_count: self.vp_count,
        })
    }

    /// The owner of `vp`.
    pub fn owner(&self, vp: VpId) -> NodeId {
        self.entries[vp.0 as usize].owner
    }

    /// The current ownership epoch of `vp` (its fencing token value).
    pub fn ownership_epoch(&self, vp: VpId) -> u64 {
        self.entries[vp.0 as usize].ownership_epoch
    }

    /// Verify a presented owner + epoch against the map.
    ///
    /// Accepts only when `epoch` equals the VP's current ownership epoch **and**
    /// `node` is the current owner. The epoch is checked first: a stale owner
    /// (epoch `<` current) — the split-brain case — is reported as
    /// [`Error::StaleEpoch`] regardless of which node it claims to be. A
    /// premature epoch (`>` current) is likewise rejected.
    pub fn verify_owner(&self, vp: VpId, node: NodeId, epoch: u64) -> Result<()> {
        let entry = self.entry(vp)?;
        if epoch != entry.ownership_epoch {
            return Err(Error::StaleEpoch {
                vp,
                presented: epoch,
                current: entry.ownership_epoch,
            });
        }
        if node != entry.owner {
            return Err(Error::NotOwner {
                vp,
                presented: node,
                current: entry.owner,
            });
        }
        Ok(())
    }

    /// Verify a [`FenceToken`] presented by `node`.
    pub fn verify_token(&self, token: FenceToken, node: NodeId) -> Result<()> {
        self.verify_owner(token.vp, node, token.epoch)
    }

    /// Mark `vp` as migrating (state only; ownership is unchanged until commit).
    pub fn mark_migrating(&mut self, vp: VpId) -> Result<()> {
        let entry = self
            .entries
            .get_mut(vp.0 as usize)
            .ok_or(Error::VpOutOfRange {
                vp,
                vp_count: self.vp_count,
            })?;
        entry.state = PartitionState::Migrating;
        Ok(())
    }

    /// Commit a new owner for `vp`, bumping its ownership epoch and the map's
    /// topology epoch (the atomic cut-over step, ADR-007 §4.1).
    ///
    /// The epoch bump is what fences the previous owner's in-flight writes.
    pub fn commit_owner(
        &mut self,
        vp: VpId,
        new_owner: NodeId,
        replicas: Vec<NodeId>,
    ) -> Result<()> {
        if vp.0 as usize >= self.entries.len() {
            return Err(Error::VpOutOfRange {
                vp,
                vp_count: self.vp_count,
            });
        }
        self.topology_epoch += 1;
        let epoch = self.topology_epoch;
        let entry = &mut self.entries[vp.0 as usize];
        entry.owner = new_owner;
        entry.ownership_epoch += 1;
        entry.replicas = replicas;
        entry.state = PartitionState::Active;
        entry.topology_epoch = epoch;
        Ok(())
    }

    /// Apply a migration plan: every moved VP gets its new owner and a bumped
    /// epoch, under a single new topology epoch.
    pub fn apply_migration(&mut self, plan: &crate::migration::MigrationPlan) -> Result<()> {
        if plan.vp_count != self.vp_count {
            return Err(Error::VpCountMismatch {
                plan: plan.vp_count,
                map: self.vp_count,
            });
        }
        if plan.moves.is_empty() {
            return Ok(());
        }
        self.topology_epoch += 1;
        let epoch = self.topology_epoch;
        for mv in &plan.moves {
            let entry = self
                .entries
                .get_mut(mv.vp.0 as usize)
                .ok_or(Error::UnknownVp { vp: mv.vp })?;
            entry.owner = mv.to;
            entry.ownership_epoch += 1;
            entry.state = PartitionState::Active;
            entry.topology_epoch = epoch;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DEFAULT_VP_COUNT;

    fn nodes(range: std::ops::Range<u64>) -> Vec<NodeId> {
        range.map(NodeId::new).collect()
    }

    #[test]
    fn build_rejects_bad_inputs() {
        assert!(matches!(
            PartitionMap::build(&nodes(0..3), 0, 3, 0),
            Err(Error::ZeroVpCount)
        ));
        assert!(matches!(
            PartitionMap::build(&[], 16, 3, 0),
            Err(Error::NoNodes)
        ));
    }

    #[test]
    fn build_is_deterministic() {
        let set = nodes(0..4);
        let a = PartitionMap::build(&set, 256, 3, 42).unwrap();
        let b = PartitionMap::build(&set, 256, 3, 42).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.vp_count(), 256);
        assert_eq!(a.topology_epoch(), 1);
        assert_eq!(a.ownership_epoch(VpId(0)), 1);
    }

    #[test]
    fn entry_out_of_range_is_typed() {
        let map = PartitionMap::build(&nodes(0..3), 16, 3, 0).unwrap();
        assert!(matches!(
            map.entry(VpId(16)),
            Err(Error::VpOutOfRange { .. })
        ));
    }

    #[test]
    fn fencing_accepts_current_and_rejects_stale_or_wrong_node() {
        let set = nodes(0..3);
        let mut map = PartitionMap::build(&set, 64, 3, 0).unwrap();
        let vp = VpId(5);
        let old = map.owner(vp);
        // Current owner at current epoch is accepted.
        map.verify_owner(vp, old, 1).unwrap();

        let new_owner = set.iter().copied().find(|&n| n != old).unwrap();
        map.commit_owner(vp, new_owner, vec![new_owner]).unwrap();
        assert_eq!(map.ownership_epoch(vp), 2);

        // The old owner presenting the old epoch is fenced (split-brain case).
        assert!(matches!(
            map.verify_owner(vp, old, 1),
            Err(Error::StaleEpoch {
                presented: 1,
                current: 2,
                ..
            })
        ));
        // The old owner presenting the new epoch is not the owner.
        assert!(matches!(
            map.verify_owner(vp, old, 2),
            Err(Error::NotOwner { .. })
        ));
        // The new owner at the new epoch is accepted; a premature epoch is not.
        map.verify_owner(vp, new_owner, 2).unwrap();
        assert!(matches!(
            map.verify_owner(vp, new_owner, 3),
            Err(Error::StaleEpoch { .. })
        ));
    }

    #[test]
    fn commit_owner_bumps_topology_and_state() {
        let set = nodes(0..3);
        let mut map = PartitionMap::build(&set, 32, 3, 0).unwrap();
        let vp = VpId(1);
        map.mark_migrating(vp).unwrap();
        assert_eq!(map.entry(vp).unwrap().state, PartitionState::Migrating);
        let t0 = map.topology_epoch();
        let new_owner = NodeId::new(9);
        map.commit_owner(vp, new_owner, vec![new_owner]).unwrap();
        assert_eq!(map.topology_epoch(), t0 + 1);
        let e = map.entry(vp).unwrap();
        assert_eq!(e.owner, new_owner);
        assert_eq!(e.state, PartitionState::Active);
        assert_eq!(e.topology_epoch, t0 + 1);
    }

    #[test]
    fn replica_set_is_recorded() {
        let map = PartitionMap::build(&nodes(0..5), 8, 3, 0).unwrap();
        let e = map.entry(VpId(0)).unwrap();
        assert_eq!(e.replicas.len(), 3);
        let uniq: std::collections::BTreeSet<_> = e.replicas.iter().collect();
        assert_eq!(uniq.len(), 3);
    }

    #[test]
    fn from_entries_round_trips_and_validates() {
        let base = PartitionMap::build(&nodes(0..3), 8, 3, 0).unwrap();
        let entries: Vec<PartitionEntry> = (0..8)
            .map(|v| base.entry(VpId(v)).unwrap().clone())
            .collect();
        let rebuilt = PartitionMap::from_entries(8, 5, entries).unwrap();
        assert_eq!(rebuilt.vp_count(), 8);
        assert_eq!(rebuilt.topology_epoch(), 5);
        assert_eq!(rebuilt.owner(VpId(0)), base.owner(VpId(0)));
        assert_eq!(rebuilt.entry(VpId(3)).unwrap().replicas.len(), 3);

        assert!(matches!(
            PartitionMap::from_entries(0, 1, Vec::new()),
            Err(Error::ZeroVpCount)
        ));
        assert!(matches!(
            PartitionMap::from_entries(8, 1, Vec::new()),
            Err(Error::EntryCountMismatch {
                entries: 0,
                vp_count: 8
            })
        ));
    }

    #[test]
    fn building_over_the_default_count_is_cheap_and_total() {
        let map = PartitionMap::build(&nodes(0..4), DEFAULT_VP_COUNT, 3, 0).unwrap();
        assert_eq!(map.entries.len(), DEFAULT_VP_COUNT as usize);
    }
}
