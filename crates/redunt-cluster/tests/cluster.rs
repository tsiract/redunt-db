//! Integration + property tests for the cluster control plane (ADR-007 §3.5,
//! WS9/M9).
//!
//! These assert the three WS9 acceptance criteria directly: (1) a node join or
//! leave updates the partition map and triggers a **safe migration** through the
//! ordered lifecycle; (2) placement **spreads replicas across failure domains**;
//! (3) the control plane is **separated from the data plane** and off the
//! ordinary write path.

use std::collections::BTreeSet;

use proptest::prelude::*;
use redunt_cluster::{
    ControlPlane, FailureDomain, MigrationPhase, NodeId, PartitionMap, Refresh, Router,
};

fn members(spec: &[(u64, u32)]) -> Vec<(NodeId, FailureDomain)> {
    spec.iter()
        .map(|&(n, d)| (NodeId::new(n), FailureDomain::new(d)))
        .collect()
}

/// WS9 acceptance 1 — a join updates the map and migrates safely.
#[test]
fn join_updates_the_map_and_migrates_safely() {
    let mut cp = ControlPlane::bootstrap(7, 256, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let old = cp.map().clone();

    let mut plan = cp.plan_join(NodeId::new(3), FailureDomain::new(0)).unwrap();
    assert!(plan.vps_moving() > 0, "a join should move some VPs");
    assert_eq!(plan.to_epoch(), old.topology_epoch() + 1);

    // Migrations begin at Snapshot and step through the ordered lifecycle.
    assert!(plan
        .migrations()
        .iter()
        .all(|m| m.phase() == MigrationPhase::Snapshot));
    plan.run();
    assert!(plan.is_complete());
    for m in plan.migrations() {
        assert_eq!(m.phase(), MigrationPhase::Retire);
    }

    // The cut-over installs the newer map and fences the old owner.
    cp.apply(&plan).unwrap();
    assert_eq!(cp.map().topology_epoch(), plan.to_epoch());
    for m in plan.migrations() {
        let old_owner = m.from.unwrap();
        let old_epoch = old.ownership_epoch(m.vp);
        assert!(
            cp.map().verify_owner(m.vp, old_owner, old_epoch).is_err(),
            "the old owner must be fenced after cut-over"
        );
        let new_epoch = cp.map().ownership_epoch(m.vp);
        cp.map().verify_owner(m.vp, m.to, new_epoch).unwrap();
    }
}

/// WS9 acceptance 1 — a leave reassigns the departing node's VPs.
#[test]
fn leave_migrates_the_departing_nodes_vps() {
    let mut cp =
        ControlPlane::bootstrap(7, 256, 3, &members(&[(0, 0), (1, 1), (2, 2), (3, 0)])).unwrap();
    let victim = NodeId::new(3);
    let owned: Vec<_> = (0..256u32)
        .map(redunt_cluster::VpId)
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

/// WS9 acceptance 2 — placement spreads replicas across failure domains.
#[test]
fn placement_spreads_replicas_across_failure_domains() {
    // Three failure domains, rf = 3 → every VP's replicas hit three domains.
    let cp = ControlPlane::bootstrap(
        7,
        256,
        3,
        &members(&[(0, 0), (1, 1), (2, 2), (3, 0), (4, 1)]),
    )
    .unwrap();
    let alloc = cp.allocator().allocate(cp.membership()).unwrap();
    assert!(alloc.spreads_across_domains(cp.membership()));
    for p in alloc.placements() {
        assert_eq!(p.replicas[0], p.owner);
        let domains: BTreeSet<u32> = p
            .replicas
            .iter()
            .map(|n| cp.membership().domain_of(*n).unwrap().get())
            .collect();
        assert_eq!(domains.len(), 3);
    }
}

/// WS9 acceptance 3 — the control plane is off the ordinary write path: the data
/// plane serves reads from its cached snapshot and only sees a change when it
/// refreshes.
#[test]
fn control_plane_is_separated_from_the_data_plane() {
    let mut cp = ControlPlane::bootstrap(7, 256, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();

    // The data plane caches an immutable snapshot.
    let mut router = Router::new(cp.view());
    let held = router.topology_epoch();

    // A membership change is planned and applied on the control plane…
    let mut plan = cp.plan_join(NodeId::new(9), FailureDomain::new(1)).unwrap();
    plan.run();
    cp.apply(&plan).unwrap();
    assert!(cp.map().topology_epoch() > held);

    // …but the data plane is untouched until it explicitly refreshes.
    assert_eq!(router.topology_epoch(), held);
    assert_eq!(router.refresh(cp.view()), Refresh::Adopted);
    assert_eq!(router.topology_epoch(), cp.map().topology_epoch());
}

/// A plan built from a bootstrap map is a valid, complete `PartitionMap`.
#[test]
fn target_map_is_a_complete_epoch_stamped_map() {
    let cp = ControlPlane::bootstrap(3, 128, 3, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let map: &PartitionMap = cp.map();
    assert_eq!(map.vp_count(), 128);
    assert_eq!(map.topology_epoch(), 1);
    for vp in 0..128u32 {
        let vp = redunt_cluster::VpId(vp);
        let entry = map.entry(vp).unwrap();
        assert_eq!(entry.replicas.len(), 3);
        assert!(cp.membership().contains(entry.owner));
    }
}

proptest! {
    /// A join moves only a bounded fraction of whole VPs (rendezvous, not modulo).
    #[test]
    fn join_moves_a_bounded_fraction(
        base in 3usize..6,
        vp_count in 64u32..512,
        seed in any::<u64>(),
    ) {
        let spec: Vec<(u64, u32)> = (0..base as u64).map(|n| (n, (n % 3) as u32)).collect();
        let cp = ControlPlane::bootstrap(seed, vp_count, 3, &members(&spec)).unwrap();
        let plan = cp.plan_join(NodeId::new(base as u64 + 10), FailureDomain::new(0)).unwrap();
        prop_assert!(plan.vps_moving() < vp_count as usize);
        prop_assert!(plan.plan().fraction() < 0.6);
    }

    /// Every VP is owned by a member and has exactly `min(rf, members)` distinct
    /// replicas, owner first.
    #[test]
    fn every_vp_is_placed_with_min_rf_distinct_replicas(
        base in 1usize..6,
        vp_count in 1u32..512,
        seed in any::<u64>(),
    ) {
        let spec: Vec<(u64, u32)> = (0..base as u64).map(|n| (n, (n % 3) as u32)).collect();
        let cp = ControlPlane::bootstrap(seed, vp_count, 3, &members(&spec)).unwrap();
        let alloc = cp.allocator().allocate(cp.membership()).unwrap();
        prop_assert_eq!(alloc.placements().len(), vp_count as usize);
        let expected = 3usize.min(base);
        for p in alloc.placements() {
            prop_assert!(cp.membership().contains(p.owner));
            prop_assert_eq!(p.replicas[0], p.owner);
            prop_assert_eq!(p.replicas.len(), expected);
            let uniq: BTreeSet<NodeId> = p.replicas.iter().copied().collect();
            prop_assert_eq!(uniq.len(), expected);
        }
        // With ≥3 domains for rf=3, placement fully spreads.
        prop_assert!(alloc.spreads_across_domains(cp.membership()));
    }
}
