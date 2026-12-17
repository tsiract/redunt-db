//! A local partition-migration simulator (ADR-007 §4.3).
//!
//! Given the current [`PartitionMap`] and a candidate member set, the simulator
//! computes **which whole VPs change owner** — the quantised movement a rebalance
//! would cause. It does no IO and moves no bytes: it is the Experiment 7 style
//! analysis that lets a placement change be judged (and compared against modulo)
//! before any real migration runs. Actual snapshot transfer and replication are
//! WS8/WS9.

use std::collections::BTreeMap;

use crate::error::Result;
use crate::ids::{NodeId, VpId};
use crate::map::PartitionMap;

/// One virtual partition changing owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VpMove {
    /// The VP being moved.
    pub vp: VpId,
    /// Its previous owner, if it had one.
    pub from: Option<NodeId>,
    /// Its new owner.
    pub to: NodeId,
}

/// The set of VP moves a rebalance would perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationPlan {
    /// The virtual-partition count the plan was computed over.
    pub vp_count: u32,
    /// The moves, ordered by VP id.
    pub moves: Vec<VpMove>,
}

impl MigrationPlan {
    /// The number of whole VPs that move.
    pub fn vps_moved(&self) -> usize {
        self.moves.len()
    }

    /// The fraction of VPs that move (`0.0..=1.0`).
    pub fn fraction(&self) -> f64 {
        if self.vp_count == 0 {
            0.0
        } else {
            self.moves.len() as f64 / f64::from(self.vp_count)
        }
    }

    /// How many VPs are taken from each previous owner.
    pub fn by_source(&self) -> BTreeMap<NodeId, usize> {
        let mut counts: BTreeMap<NodeId, usize> = BTreeMap::new();
        for mv in &self.moves {
            if let Some(from) = mv.from {
                *counts.entry(from).or_insert(0) += 1;
            }
        }
        counts
    }

    /// How many VPs arrive at each new owner.
    pub fn by_target(&self) -> BTreeMap<NodeId, usize> {
        let mut counts: BTreeMap<NodeId, usize> = BTreeMap::new();
        for mv in &self.moves {
            *counts.entry(mv.to).or_insert(0) += 1;
        }
        counts
    }
}

/// Compute the moves required to bring `current` to a placement over
/// `target_nodes` (with replication factor `rf` and cluster `seed`).
pub fn plan_rebalance(
    current: &PartitionMap,
    target_nodes: &[NodeId],
    rf: usize,
    seed: u64,
) -> Result<MigrationPlan> {
    let target = PartitionMap::build(target_nodes, current.vp_count(), rf, seed)?;
    Ok(plan_between(current, &target))
}

/// Compute the moves that take `current` to `target` (same VP count).
pub fn plan_between(current: &PartitionMap, target: &PartitionMap) -> MigrationPlan {
    debug_assert_eq!(current.vp_count(), target.vp_count());
    let mut moves = Vec::new();
    for vp in 0..current.vp_count() {
        let vp = VpId(vp);
        let from = Some(current.owner(vp));
        let to = target.owner(vp);
        if from != Some(to) {
            moves.push(VpMove { vp, from, to });
        }
    }
    MigrationPlan {
        vp_count: current.vp_count(),
        moves,
    }
}

/// Estimate how many *records* a plan moves, given each VP's record count.
///
/// The estimate is exact for the supplied counts: movement is whole-VP, so the
/// records moved are exactly the union of the moved VPs' records.
pub fn estimate_records_moved<F>(plan: &MigrationPlan, records_per_vp: F) -> u64
where
    F: Fn(VpId) -> u64,
{
    plan.moves.iter().map(|mv| records_per_vp(mv.vp)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(range: std::ops::Range<u64>) -> Vec<NodeId> {
        range.map(NodeId::new).collect()
    }

    #[test]
    fn adding_a_node_moves_only_a_fraction_and_not_modulo() {
        let vp_count = 4096;
        let before = PartitionMap::build(&nodes(0..4), vp_count, 3, 0).unwrap();
        let mut target = nodes(0..4);
        target.push(NodeId::new(4));
        let plan = plan_rebalance(&before, &target, 3, 0).unwrap();

        // Rendezvous moves ~1/(N+1) = ~20%; modulo would move ~N/(N+1) = ~80%.
        let frac = plan.fraction();
        assert!(
            (0.05..0.40).contains(&frac),
            "rendezvous moved {frac} of VPs (expected ~0.20)"
        );
        assert!(plan.vps_moved() > 0);
    }

    #[test]
    fn movement_is_quantized_to_whole_vps_and_sourced_evenly() {
        let vp_count = 4096;
        let before = PartitionMap::build(&nodes(0..4), vp_count, 3, 0).unwrap();
        let mut target = nodes(0..4);
        target.push(NodeId::new(4));
        let plan = plan_rebalance(&before, &target, 3, 0).unwrap();

        // Every moved VP has a concrete previous owner.
        assert!(plan.moves.iter().all(|mv| mv.from.is_some()));
        // The new node should receive roughly its share (~1/5).
        let arrived = plan.by_target().get(&NodeId::new(4)).copied().unwrap_or(0);
        let share = arrived as f64 / f64::from(vp_count);
        assert!((0.12..0.28).contains(&share), "new node got {share}");

        // Sources are the four existing nodes, roughly evenly.
        assert_eq!(plan.by_source().len(), 4);
        for (&src, &count) in &plan.by_source() {
            let s = count as f64 / f64::from(vp_count);
            assert!((0.02..0.10).contains(&s), "source {src} lost {s}");
        }
    }

    #[test]
    fn removal_also_moves_a_fraction() {
        let vp_count = 1024;
        let before = PartitionMap::build(&nodes(0..5), vp_count, 3, 0).unwrap();
        let target = nodes(0..4); // drop node 4
        let plan = plan_rebalance(&before, &target, 3, 0).unwrap();
        // Node 4's ~1/5 must move away; the rest stay.
        let frac = plan.fraction();
        assert!((0.10..0.35).contains(&frac), "removal moved {frac}");
    }

    #[test]
    fn no_change_means_no_moves() {
        let set = nodes(0..4);
        let before = PartitionMap::build(&set, 512, 3, 0).unwrap();
        let same = PartitionMap::build(&set, 512, 3, 0).unwrap();
        let plan = plan_between(&before, &same);
        assert_eq!(plan.vps_moved(), 0);
        assert_eq!(plan.fraction(), 0.0);
    }

    #[test]
    fn records_moved_sums_moved_vps_exactly() {
        let before = PartitionMap::build(&nodes(0..3), 64, 3, 7).unwrap();
        let mut target = nodes(0..3);
        target.push(NodeId::new(3));
        let plan = plan_rebalance(&before, &target, 3, 7).unwrap();

        let moved = estimate_records_moved(&plan, |_vp| 10);
        assert_eq!(moved, plan.vps_moved() as u64 * 10);
    }

    #[test]
    fn apply_migration_bumps_epochs_once() {
        let vp_count = 128;
        let before = PartitionMap::build(&nodes(0..3), vp_count, 3, 0).unwrap();
        let mut target = nodes(0..3);
        target.push(NodeId::new(3));
        let plan = plan_rebalance(&before, &target, 3, 0).unwrap();

        let mut map = before.clone();
        map.apply_migration(&plan).unwrap();
        assert_eq!(map.topology_epoch(), before.topology_epoch() + 1);
        // Every moved VP now matches the plan and has a higher epoch.
        for mv in &plan.moves {
            assert_eq!(map.owner(mv.vp), mv.to);
            assert_eq!(
                map.ownership_epoch(mv.vp),
                before.ownership_epoch(mv.vp) + 1
            );
        }
        // A planned stale write is now fenced.
        let mv = &plan.moves[0];
        let old = mv.from.unwrap();
        assert!(map.verify_owner(mv.vp, old, 1).is_err());
    }
}
