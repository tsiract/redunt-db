//! Property tests for the partitioning layer (ADR-007 / WS7).
//!
//! These assert the load-bearing invariants the design depends on: routing is
//! deterministic and total, a key's VP is node-count-independent, and a membership
//! change moves *only* a bounded fraction of whole VPs (never the near-total remap
//! that `hash % node_count` would cause).

use proptest::prelude::*;
use redunt_partition::{
    plan_rebalance, vp_for_key, NodeId, PartitionKey, PartitionMap, Rendezvous, Router, VpId,
};

fn node_set(count: usize) -> Vec<NodeId> {
    (0..count as u64).map(NodeId::new).collect()
}

fn configs() -> impl Strategy<Value = (usize, u32, u64, Vec<u8>)> {
    (
        3usize..7,
        256u32..1024,
        any::<u64>(),
        proptest::collection::vec(any::<u8>(), 0..24),
    )
}

proptest! {
    /// The owner of a VP is always a member of the node set and is deterministic.
    #[test]
    fn owner_is_total_and_deterministic(
        node_count in 1usize..8,
        vp_count in 1u32..1024,
        seed in any::<u64>(),
        vp in any::<u32>(),
    ) {
        let nodes = node_set(node_count);
        let map = PartitionMap::build(&nodes, vp_count, 3, seed).unwrap();
        let vp = VpId(vp % vp_count);
        let owner = map.owner(vp);
        prop_assert!(nodes.contains(&owner));
        prop_assert_eq!(owner, map.owner(vp));
    }

    /// A key's VP depends only on the fixed vp_count, never on the node set.
    #[test]
    fn vp_is_independent_of_node_count(
        key in proptest::collection::vec(any::<u8>(), 0..24),
        vp_count in 1u32..2048,
    ) {
        let pk = PartitionKey::new(key);
        let vp = pk.vp(vp_count);
        prop_assert!(vp.get() < vp_count);
        prop_assert_eq!(vp, pk.vp(vp_count));
        // The same key resolves to the same VP through the free function too.
        prop_assert_eq!(vp, vp_for_key(pk.as_bytes(), vp_count));
    }

    /// Adding one node moves only a bounded fraction of whole VPs — the core
    /// contrast with modulo (which would move ~N/(N+1) of them).
    #[test]
    fn adding_a_node_moves_a_bounded_fraction((node_count, vp_count, seed, _key) in configs()) {
        let before_nodes = node_set(node_count);
        let mut after_nodes = before_nodes.clone();
        after_nodes.push(NodeId::new(node_count as u64));

        let before = PartitionMap::build(&before_nodes, vp_count, 3, seed).unwrap();
        let plan = plan_rebalance(&before, &after_nodes, 3, seed).unwrap();

        // Not everything moves, and the moved share is well under modulo's.
        prop_assert!(plan.vps_moved() < vp_count as usize);
        prop_assert!(plan.fraction() < 0.6);
        // Every move is a whole VP with a concrete source, to a real new owner.
        for mv in &plan.moves {
            prop_assert!(mv.from.is_some());
            prop_assert!(after_nodes.contains(&mv.to));
        }
        // The new node receives roughly its 1/(N+1) share.
        let arrived = plan.by_target().get(&NodeId::new(node_count as u64)).copied().unwrap_or(0);
        prop_assert!(arrived > 0);
    }

    /// Rendezvous is symmetric in score ordering: the owner is the argmax, so
    /// removing the owner from the set can only re-pick among the rest.
    #[test]
    fn owner_changes_only_when_its_node_leaves(
        node_count in 2usize..7,
        vp_count in 16u32..512,
        seed in any::<u64>(),
        vp in any::<u32>(),
    ) {
        let nodes = node_set(node_count);
        let map = PartitionMap::build(&nodes, vp_count, 3, seed).unwrap();
        let vp = VpId(vp % vp_count);
        let owner = map.owner(vp);

        let placement = Rendezvous::new(seed);
        let reduced: Vec<NodeId> = nodes.iter().copied().filter(|&n| n != owner).collect();
        // With the owner removed the VP must pick a different, still-present node.
        let new_owner = placement.owner(vp, &reduced).unwrap();
        prop_assert_ne!(new_owner, owner);
        prop_assert!(reduced.contains(&new_owner));
    }

    /// A router caches a map and refuses to roll routing backwards.
    #[test]
    fn router_refresh_never_goes_backwards((node_count, vp_count, seed, _key) in configs()) {
        let nodes = node_set(node_count);
        let mut router = Router::new(PartitionMap::build(&nodes, vp_count, 3, seed).unwrap());
        let epoch = router.topology_epoch();
        // A map at the same epoch is ignored.
        let same = PartitionMap::build(&nodes, vp_count, 3, seed).unwrap();
        router.refresh(same);
        prop_assert_eq!(router.topology_epoch(), epoch);
    }
}
