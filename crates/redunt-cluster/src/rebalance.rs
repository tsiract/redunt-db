//! Rebalancing: turning a membership change into a safe, ordered migration
//! (WS9 acceptance 1), plus the [`ControlPlane`] that owns membership + map.
//!
//! When a node joins or leaves, the allocator produces a new placement. The VPs
//! whose **owner changes** are migrated through the ordered lifecycle
//!
//! ```text
//! Snapshot → CatchUp → EpochBump → Activate → Retire        (ADR-007 §4.1)
//! ```
//!
//! The new owner first receives a **snapshot**, then the **catch-up** tail; only
//! then is the ownership **epoch bumped** — the commit point that also *fences*
//! the old owner — the new owner is **activated**, and the old owner is
//! **retired**. [`ControlPlane::apply`] refuses to install the target map until
//! every migration has run to completion, so the epoch bump can never be
//! committed ahead of catch-up.
//!
//! A VP whose owner is unchanged but whose replica *set* changed (a new node
//! became an extra replica) is not an owner migration and so is not in the
//! plan: growing a replica set is log shipping (WS8), not a fencing event.

use redunt_partition::{MigrationPlan, NodeId, PartitionEntry, PartitionMap, PartitionState, VpId};

use crate::allocator::Allocator;
use crate::error::{Error, Result};
use crate::membership::{FailureDomain, Membership};

/// The ordered lifecycle phases of a single owner migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationPhase {
    /// Copy a consistent snapshot of the VP to the new owner.
    Snapshot,
    /// Ship the log tail so the new owner is current.
    CatchUp,
    /// Commit the new owner and bump the ownership epoch (fences the old owner).
    EpochBump,
    /// The new owner serves reads and writes.
    Activate,
    /// The old owner drains and is retired.
    Retire,
}

impl MigrationPhase {
    /// The next phase, or `None` at the terminal phase.
    pub const fn next(self) -> Option<MigrationPhase> {
        match self {
            MigrationPhase::Snapshot => Some(MigrationPhase::CatchUp),
            MigrationPhase::CatchUp => Some(MigrationPhase::EpochBump),
            MigrationPhase::EpochBump => Some(MigrationPhase::Activate),
            MigrationPhase::Activate => Some(MigrationPhase::Retire),
            MigrationPhase::Retire => None,
        }
    }

    /// Whether this is the terminal phase.
    pub const fn is_terminal(self) -> bool {
        matches!(self, MigrationPhase::Retire)
    }

    /// The phase's position in the order (`0..=4`).
    pub const fn ordinal(self) -> u8 {
        match self {
            MigrationPhase::Snapshot => 0,
            MigrationPhase::CatchUp => 1,
            MigrationPhase::EpochBump => 2,
            MigrationPhase::Activate => 3,
            MigrationPhase::Retire => 4,
        }
    }
}

/// One VP's owner migration in flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpMigration {
    /// The virtual partition moving.
    pub vp: VpId,
    /// The previous owner, if the VP had one.
    pub from: Option<NodeId>,
    /// The new owner.
    pub to: NodeId,
    phase: MigrationPhase,
}

impl VpMigration {
    fn new(vp: VpId, from: Option<NodeId>, to: NodeId) -> Self {
        VpMigration {
            vp,
            from,
            to,
            phase: MigrationPhase::Snapshot,
        }
    }

    /// The current phase.
    pub fn phase(&self) -> MigrationPhase {
        self.phase
    }

    /// Advance one phase, saturating at [`MigrationPhase::Retire`].
    pub fn advance(&mut self) -> MigrationPhase {
        if let Some(next) = self.phase.next() {
            self.phase = next;
        }
        self.phase
    }

    /// Drive the migration to completion, returning the phases stepped through
    /// (including the starting phase).
    pub fn run(&mut self) -> Vec<MigrationPhase> {
        let mut seen = vec![self.phase];
        while !self.phase.is_terminal() {
            seen.push(self.advance());
        }
        seen
    }

    /// Whether the migration has reached the terminal phase.
    pub fn is_complete(&self) -> bool {
        self.phase.is_terminal()
    }
}

/// A planned rebalance: the new membership, the target map, the whole-VP moves,
/// and the per-VP migration lifecycles to drive.
///
/// Planning does **not** mutate the live map; the cut-over is
/// [`ControlPlane::apply`], which requires [`Rebalance::is_complete`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rebalance {
    membership: Membership,
    from_epoch: u64,
    target: PartitionMap,
    plan: MigrationPlan,
    migrations: Vec<VpMigration>,
}

impl Rebalance {
    /// The membership after the change.
    pub fn membership(&self) -> &Membership {
        &self.membership
    }

    /// The topology epoch the rebalance started from.
    pub fn from_epoch(&self) -> u64 {
        self.from_epoch
    }

    /// The topology epoch the rebalance installs.
    pub fn to_epoch(&self) -> u64 {
        self.target.topology_epoch()
    }

    /// The whole-VP moves (WS7's [`MigrationPlan`]).
    pub fn plan(&self) -> &MigrationPlan {
        &self.plan
    }

    /// The per-VP migration lifecycles.
    pub fn migrations(&self) -> &[VpMigration] {
        &self.migrations
    }

    /// The number of VPs changing owner.
    pub fn vps_moving(&self) -> usize {
        self.migrations.len()
    }

    /// Whether the membership change moves no VP owner.
    pub fn is_noop(&self) -> bool {
        self.migrations.is_empty()
    }

    /// The target partition map (the map the cut-over installs).
    pub fn target(&self) -> &PartitionMap {
        &self.target
    }

    /// Drive every migration through its ordered lifecycle.
    pub fn run(&mut self) {
        for m in &mut self.migrations {
            m.run();
        }
    }

    /// Whether every migration has reached [`MigrationPhase::Retire`].
    pub fn is_complete(&self) -> bool {
        self.migrations.iter().all(VpMigration::is_complete)
    }
}

/// Build the target map for a new membership: the allocator's placement, with
/// the ownership epoch of every VP whose owner changed bumped by one — the
/// fencing token that makes the cut-over safe.
fn build_target(
    current: &PartitionMap,
    membership: &Membership,
    allocator: &Allocator,
) -> Result<PartitionMap> {
    let allocation = allocator.allocate(membership)?;
    let topology_epoch = current.topology_epoch() + 1;
    let mut entries = Vec::with_capacity(allocation.vp_count() as usize);
    for p in allocation.placements() {
        let prev = current.entry(p.vp)?;
        let ownership_epoch = if prev.owner != p.owner {
            prev.ownership_epoch + 1
        } else {
            prev.ownership_epoch
        };
        entries.push(PartitionEntry {
            owner: p.owner,
            ownership_epoch,
            replicas: p.replicas.clone(),
            state: PartitionState::Active,
            topology_epoch,
        });
    }
    Ok(PartitionMap::from_entries(
        allocation.vp_count(),
        topology_epoch,
        entries,
    )?)
}

/// The cluster control plane: the authoritative membership, the current
/// partition map, and the allocator (ADR-007 §3.5).
///
/// This is deliberately separate from the data plane. The data plane reads a
/// cached, immutable [`PartitionMap`] snapshot ([`ControlPlane::view`]); a
/// membership change is only *planned* here and never touches the ordinary write
/// path (WS9 acceptance 3).
#[derive(Clone, Debug)]
pub struct ControlPlane {
    allocator: Allocator,
    membership: Membership,
    map: PartitionMap,
}

impl ControlPlane {
    /// Bootstrap a cluster from an initial membership.
    pub fn bootstrap(
        seed: u64,
        vp_count: u32,
        rf: usize,
        members: &[(NodeId, FailureDomain)],
    ) -> Result<Self> {
        if members.is_empty() {
            return Err(Error::EmptyCluster);
        }
        let allocator = Allocator::new(seed, vp_count, rf)?;
        let mut membership = Membership::new();
        for &(node, domain) in members {
            membership.join(node, domain)?;
        }
        let map = allocator.allocate(&membership)?.to_map(1)?;
        Ok(ControlPlane {
            allocator,
            membership,
            map,
        })
    }

    /// The current membership.
    pub fn membership(&self) -> &Membership {
        &self.membership
    }

    /// The current partition map.
    pub fn map(&self) -> &PartitionMap {
        &self.map
    }

    /// The allocator.
    pub fn allocator(&self) -> &Allocator {
        &self.allocator
    }

    /// An immutable snapshot of the routing map, for the data plane to cache —
    /// the only thing the write path ever reads.
    pub fn view(&self) -> PartitionMap {
        self.map.clone()
    }

    /// Plan a node join without mutating the live map.
    pub fn plan_join(&self, node: NodeId, domain: FailureDomain) -> Result<Rebalance> {
        let mut membership = self.membership.clone();
        membership.join(node, domain)?;
        self.plan_membership(membership)
    }

    /// Plan a node leave without mutating the live map.
    pub fn plan_leave(&self, node: NodeId) -> Result<Rebalance> {
        let mut membership = self.membership.clone();
        membership.leave(node)?;
        self.plan_membership(membership)
    }

    fn plan_membership(&self, membership: Membership) -> Result<Rebalance> {
        let target = build_target(&self.map, &membership, &self.allocator)?;
        let plan = redunt_partition::plan_between(&self.map, &target);
        let migrations = plan
            .moves
            .iter()
            .map(|mv| VpMigration::new(mv.vp, mv.from, mv.to))
            .collect();
        Ok(Rebalance {
            membership,
            from_epoch: self.map.topology_epoch(),
            target,
            plan,
            migrations,
        })
    }

    /// Apply a completed rebalance: install the target map (the cut-over) and
    /// adopt the new membership.
    ///
    /// Requires every migration to have completed, so the epoch bump cannot be
    /// committed before catch-up.
    pub fn apply(&mut self, rebalance: &Rebalance) -> Result<()> {
        if !rebalance.is_complete() {
            return Err(Error::RebalanceIncomplete {
                from_epoch: rebalance.from_epoch,
            });
        }
        self.membership = rebalance.membership.clone();
        self.map = rebalance.target.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(spec: &[(u64, u32)]) -> Vec<(NodeId, FailureDomain)> {
        spec.iter()
            .map(|&(n, d)| (NodeId::new(n), FailureDomain::new(d)))
            .collect()
    }

    #[test]
    fn migration_phases_run_in_order_to_completion() {
        let mut m = VpMigration::new(VpId(1), Some(NodeId::new(1)), NodeId::new(2));
        assert_eq!(m.phase(), MigrationPhase::Snapshot);
        let seen = m.run();
        assert_eq!(
            seen,
            vec![
                MigrationPhase::Snapshot,
                MigrationPhase::CatchUp,
                MigrationPhase::EpochBump,
                MigrationPhase::Activate,
                MigrationPhase::Retire,
            ]
        );
        assert!(m.is_complete());
        // Advancing past the terminal phase saturates.
        assert_eq!(m.advance(), MigrationPhase::Retire);
        assert!(MigrationPhase::Snapshot.ordinal() < MigrationPhase::EpochBump.ordinal());
    }

    #[test]
    fn join_plans_a_safe_migration_and_bumps_the_epoch() {
        let cp = ControlPlane::bootstrap(7, 256, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
        let old = cp.map().clone();
        let mut plan = cp.plan_join(NodeId::new(3), FailureDomain::new(0)).unwrap();

        assert!(plan.vps_moving() > 0);
        assert_eq!(plan.from_epoch(), old.topology_epoch());
        assert_eq!(plan.to_epoch(), old.topology_epoch() + 1);
        // Every migration starts at Snapshot; the cut-over is not yet applied.
        assert!(plan
            .migrations()
            .iter()
            .all(|m| m.phase() == MigrationPhase::Snapshot));
        assert!(!plan.is_complete());

        plan.run();
        assert!(plan.is_complete());
        // The target fences the old owner and accepts the new one.
        for m in plan.migrations() {
            let old_owner = m.from.unwrap();
            let old_epoch = old.ownership_epoch(m.vp);
            assert!(plan
                .target()
                .verify_owner(m.vp, old_owner, old_epoch)
                .is_err());
            let new_epoch = plan.target().ownership_epoch(m.vp);
            plan.target().verify_owner(m.vp, m.to, new_epoch).unwrap();
        }
    }

    #[test]
    fn apply_requires_completion_then_installs_the_map() {
        let mut cp =
            ControlPlane::bootstrap(7, 128, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
        let mut plan = cp.plan_join(NodeId::new(9), FailureDomain::new(0)).unwrap();
        let target_epoch = plan.to_epoch();

        // Applying before completion is rejected.
        assert!(matches!(
            cp.apply(&plan),
            Err(Error::RebalanceIncomplete { .. })
        ));
        assert_eq!(cp.map().topology_epoch(), 1);

        plan.run();
        cp.apply(&plan).unwrap();
        assert_eq!(cp.map().topology_epoch(), target_epoch);
        assert!(cp.membership().contains(NodeId::new(9)));
    }

    #[test]
    fn leave_reassigns_the_departing_nodes_vps() {
        let mut cp =
            ControlPlane::bootstrap(7, 256, 3, &members(&[(0, 0), (1, 1), (2, 2), (3, 0)]))
                .unwrap();
        let victim = NodeId::new(3);
        let owned: Vec<VpId> = (0..256)
            .map(VpId)
            .filter(|&vp| cp.map().owner(vp) == victim)
            .collect();
        assert!(!owned.is_empty());

        let mut plan = cp.plan_leave(victim).unwrap();
        plan.run();
        cp.apply(&plan).unwrap();
        assert!(!cp.membership().contains(victim));
        for vp in owned {
            assert_ne!(cp.map().owner(vp), victim);
        }
    }

    #[test]
    fn unmoved_vps_keep_their_ownership_epoch() {
        let cp = ControlPlane::bootstrap(7, 512, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
        let old = cp.map().clone();
        let mut plan = cp.plan_join(NodeId::new(3), FailureDomain::new(1)).unwrap();
        plan.run();
        let target = plan.target();
        let moving: std::collections::BTreeSet<VpId> =
            plan.migrations().iter().map(|m| m.vp).collect();
        for vp in 0..512 {
            let vp = VpId(vp);
            if moving.contains(&vp) {
                assert_eq!(target.ownership_epoch(vp), old.ownership_epoch(vp) + 1);
            } else {
                assert_eq!(target.ownership_epoch(vp), old.ownership_epoch(vp));
            }
        }
    }
}
