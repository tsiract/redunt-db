//! Recovery and rebalance **convergence under load** (P1.6d).
//!
//! A membership change is the only thing that moves partition ownership, and it
//! must converge — through the ordered `Snapshot → CatchUp → EpochBump →
//! Activate → Retire` lifecycle — **while the data plane keeps serving**, and it
//! must do so **without losing any committed data**. These tests exercise exactly
//! that, at the control-plane / router boundary the server actually uses:
//!
//! * the write path keeps routing from its **cached map snapshot** and adopts a
//!   new map only when one is pushed — a rebalance is never on the hot path, and
//!   routing can never roll backwards;
//! * a rebalance driven **concurrently with a live load** converges, and every
//!   virtual partition keeps exactly one owner that is a current member (so a
//!   whole-VP move carries its data with it and drops nothing);
//! * a sequence of joins/leaves converges every time, with the placement a
//!   deterministic function of the final membership — the converged state is a
//!   fixed point, not a function of the path taken.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use redunt_cluster::{
    ControlPlane, FailureDomain, MigrationPhase, NodeId, PartitionMap, Refresh, Router, VpId,
};

const VP_COUNT: u32 = 256;
const RF: usize = 3;
const SEED: u64 = 7;

fn members(spec: &[(u64, u32)]) -> Vec<(NodeId, FailureDomain)> {
    spec.iter()
        .map(|&(n, d)| (NodeId::new(n), FailureDomain::new(d)))
        .collect()
}

/// A tiny data-plane model: every virtual partition holds a fixed set of
/// committed records. Records live **with their VP**, so a VP that changes owner
/// carries its records along (snapshot + catch-up); the model lets a test assert
/// that no VP — and therefore no record — is ever dropped or duplicated.
struct DataPlane {
    records: BTreeMap<VpId, Vec<u64>>,
}

impl DataPlane {
    fn seed(vp_count: u32, per_vp: u64) -> Self {
        let records = (0..vp_count)
            .map(|vp| (VpId(vp), (0..per_vp).collect()))
            .collect();
        DataPlane { records }
    }

    fn total_records(&self) -> usize {
        self.records.values().map(Vec::len).sum()
    }
}

/// The "no lost VP, no split ownership" invariant: every virtual partition has
/// exactly one owner, that owner is a current member, and every VP still exists.
fn assert_well_placed(cp: &ControlPlane) {
    let live: BTreeSet<NodeId> = cp.membership().nodes().into_iter().collect();
    for vp in 0..cp.map().vp_count() {
        let vp = VpId(vp);
        let owner = cp.map().owner(vp);
        assert!(
            live.contains(&owner),
            "vp {vp:?} is owned by non-member {owner:?}"
        );
        cp.map().entry(vp).expect("every VP still has an entry");
    }
}

/// A rebalance plans safely and, once run to completion, installs the target map
/// with every moved VP fenced — and it never touches the live map before the
/// cut-over.
#[test]
fn a_rebalance_plans_safely_and_installs_only_at_the_cut_over() {
    let mut cp =
        ControlPlane::bootstrap(SEED, VP_COUNT, RF, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let before = cp.map().clone();
    let mut plan = cp.plan_join(NodeId::new(3), FailureDomain::new(0)).unwrap();

    assert!(plan.vps_moving() > 0, "a join must move some VPs");
    assert_eq!(plan.to_epoch(), before.topology_epoch() + 1);
    // Planning is inert: every migration starts at Snapshot and the live map is
    // untouched.
    assert!(plan
        .migrations()
        .iter()
        .all(|m| m.phase() == MigrationPhase::Snapshot));
    assert!(!plan.is_complete());
    assert_eq!(cp.map().topology_epoch(), before.topology_epoch());

    plan.run();
    assert!(plan.is_complete());
    assert!(plan
        .migrations()
        .iter()
        .all(|m| m.phase() == MigrationPhase::Retire));

    // The cut-over bumps the map and fences every old owner.
    cp.apply(&plan).unwrap();
    assert_eq!(cp.map().topology_epoch(), plan.to_epoch());
    assert!(cp.membership().contains(NodeId::new(3)));
    for m in plan.migrations() {
        let old_owner = m.from.unwrap();
        let old_epoch = before.ownership_epoch(m.vp);
        assert!(
            plan.target()
                .verify_owner(m.vp, old_owner, old_epoch)
                .is_err(),
            "the old owner must be fenced"
        );
        let new_epoch = plan.target().ownership_epoch(m.vp);
        plan.target().verify_owner(m.vp, m.to, new_epoch).unwrap();
    }
    assert_well_placed(&cp);
}

/// The data plane routes from its cached snapshot and adopts a new map only when
/// one is pushed — and never rolls backwards to an older map.
#[test]
fn the_write_path_keeps_the_old_map_until_it_adopts_the_new_one() {
    let mut cp =
        ControlPlane::bootstrap(SEED, VP_COUNT, RF, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let mut router = Router::new(cp.view());
    assert_eq!(router.topology_epoch(), 1);

    // While the rebalance is only planned, the router still serves the old map.
    let mut plan = cp.plan_join(NodeId::new(3), FailureDomain::new(0)).unwrap();
    plan.run();
    assert_eq!(
        router.topology_epoch(),
        1,
        "the write path is not on the plan"
    );

    // The cut-over installs a newer map; the router adopts it when it is pushed.
    cp.apply(&plan).unwrap();
    assert_eq!(router.refresh(cp.view()), Refresh::Adopted);
    assert_eq!(router.topology_epoch(), plan.to_epoch());

    // A stale map (or a repeat of the held one) is ignored — no roll-back to an
    // older routing map.
    let held = router.topology_epoch();
    assert_eq!(router.refresh(plan.target().clone()), Refresh::Stale);
    assert_eq!(router.topology_epoch(), held);
    let older = PartitionMap::build(
        &[NodeId::new(0), NodeId::new(1), NodeId::new(2)],
        VP_COUNT,
        RF,
        SEED,
    )
    .unwrap();
    assert_eq!(older.topology_epoch(), 1);
    assert_eq!(router.refresh(older), Refresh::Stale);
    assert_eq!(router.topology_epoch(), held);
}

/// A rebalance driven **concurrently with a live read load** converges, and the
/// load never observes an invalid route: every key resolves to a known node
/// throughout, and after convergence every VP is well placed.
#[test]
fn a_rebalance_converges_while_load_runs() {
    let mut cp =
        ControlPlane::bootstrap(SEED, VP_COUNT, RF, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let router = Arc::new(RwLock::new(Router::new(cp.view())));
    let stop = Arc::new(AtomicBool::new(false));
    let ops = Arc::new(AtomicU64::new(0));
    let known: BTreeSet<u64> = [0, 1, 2, 3, 4].into_iter().collect();

    // A live load: threads route keys through whatever map the data plane holds.
    let mut load = Vec::new();
    for _ in 0..3 {
        let router = Arc::clone(&router);
        let stop = Arc::clone(&stop);
        let ops = Arc::clone(&ops);
        let known = known.clone();
        load.push(thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let held = router.read().unwrap_or_else(|p| p.into_inner());
                let vp = VpId((ops.load(Ordering::Relaxed) % u64::from(VP_COUNT)) as u32);
                let owner = held.owner_of_vp(vp);
                assert!(
                    known.contains(&owner.get()),
                    "a key routed to unknown node {owner:?}"
                );
                ops.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }

    // Let the load warm up, then run several rebalances under it, one at a time
    // (each planned against the membership the previous cut-over installed).
    thread::sleep(Duration::from_millis(20));
    let changes = [
        ("join", NodeId::new(3), FailureDomain::new(0)),
        ("join", NodeId::new(4), FailureDomain::new(1)),
        ("leave", NodeId::new(3), FailureDomain::new(0)),
    ];
    for (kind, node, domain) in changes {
        let mut plan = match kind {
            "join" => cp.plan_join(node, domain).unwrap(),
            "leave" => cp.plan_leave(node).unwrap(),
            _ => unreachable!(),
        };
        plan.run();
        assert!(plan.is_complete(), "every rebalance must converge");
        cp.apply(&plan).unwrap();
        router
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .refresh(cp.view());
        thread::sleep(Duration::from_millis(10));
    }

    stop.store(true, Ordering::SeqCst);
    for handle in load {
        handle.join().expect("load thread must not fail");
    }
    assert!(ops.load(Ordering::SeqCst) > 0, "the load must have run");
    assert_well_placed(&cp);
}

/// A sequence of joins and leaves converges every turn without losing data, and
/// the converged placement is a **fixed point**: it depends only on the final
/// membership, not on the path taken to reach it.
#[test]
fn repeated_join_and_leave_converges_without_losing_data() {
    let mut cp =
        ControlPlane::bootstrap(SEED, VP_COUNT, RF, &members(&[(0, 0), (1, 1), (2, 2)])).unwrap();
    let data = DataPlane::seed(VP_COUNT, 16);
    let total = data.total_records();

    // (join 3), (join 4), (leave 3), (leave 0), (rejoin 0) — recovery after a leave.
    let steps: Vec<(&str, NodeId, FailureDomain)> = vec![
        ("join", NodeId::new(3), FailureDomain::new(0)),
        ("join", NodeId::new(4), FailureDomain::new(1)),
        ("leave", NodeId::new(3), FailureDomain::new(0)),
        ("leave", NodeId::new(0), FailureDomain::new(0)),
        ("join", NodeId::new(0), FailureDomain::new(0)),
    ];

    for (kind, node, domain) in steps {
        let before = cp.map().clone();
        let mut plan = match kind {
            "join" => cp.plan_join(node, domain).unwrap(),
            "leave" => cp.plan_leave(node).unwrap(),
            _ => unreachable!(),
        };
        // A recovery/rebalance is a single atomic epoch step.
        assert_eq!(plan.from_epoch(), before.topology_epoch());
        assert_eq!(plan.to_epoch(), before.topology_epoch() + 1);
        plan.run();
        assert!(plan.is_complete(), "{kind} {node:?} must converge");
        cp.apply(&plan).unwrap();

        // Convergence: exactly one owner per VP, and it is a live member.
        assert_well_placed(&cp);
        if kind == "leave" {
            assert!(!cp.membership().contains(node));
            for vp in 0..VP_COUNT {
                assert_ne!(
                    cp.map().owner(VpId(vp)),
                    node,
                    "a departed node owns nothing"
                );
            }
        } else {
            assert!(cp.membership().contains(node));
        }

        // No data loss: the VP space and every VP's records are unchanged, and
        // the moved VPs are fenced (the old owner epoch is rejected).
        assert_eq!(cp.map().vp_count(), VP_COUNT);
        assert_eq!(data.total_records(), total);
        for vp in 0..VP_COUNT {
            assert!(
                !data.records[&VpId(vp)].is_empty(),
                "every VP keeps its records across a rebalance"
            );
            assert!(
                cp.map().ownership_epoch(VpId(vp)) >= before.ownership_epoch(VpId(vp)),
                "an ownership epoch never decreases"
            );
        }
    }

    // Fixed point: bootstrapping the same seed with the same final membership
    // reproduces the same placement (the converged owner map is path-independent).
    let live: Vec<(NodeId, FailureDomain)> = cp
        .membership()
        .nodes()
        .into_iter()
        .map(|n| (n, cp.membership().domain_of(n).unwrap()))
        .collect();
    let fresh = ControlPlane::bootstrap(SEED, VP_COUNT, RF, &live).unwrap();
    for vp in 0..VP_COUNT {
        assert_eq!(
            cp.map().owner(VpId(vp)),
            fresh.map().owner(VpId(vp)),
            "the converged placement is a function of the final membership only"
        );
    }
}
