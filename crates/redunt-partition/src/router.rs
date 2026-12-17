//! The router: a cached partition map plus epoch-guarded refresh.
//!
//! A router answers *"which node owns this key?"* from a cached [`PartitionMap`]
//! without contacting the control plane on the hot path (ADR-007 §3). It adopts a
//! new map only when it observes a strictly newer `topology_epoch`, so a delayed
//! or reordered map update can never roll routing backwards.

use std::sync::Arc;

use crate::error::Result;
use crate::ids::{NodeId, VpId};
use crate::keys::PartitionKey;
use crate::map::{FenceToken, PartitionMap};

/// The outcome of a map refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// The presented map was newer and is now held.
    Adopted,
    /// The presented map was not newer and was ignored.
    Stale,
}

/// A routing cache over a partition map.
#[derive(Clone, Debug)]
pub struct Router {
    map: Arc<PartitionMap>,
}

impl Router {
    /// Build a router holding `map`.
    pub fn new(map: PartitionMap) -> Self {
        Router { map: Arc::new(map) }
    }

    /// The map currently held.
    pub fn map(&self) -> &PartitionMap {
        &self.map
    }

    /// The held topology epoch.
    pub fn topology_epoch(&self) -> u64 {
        self.map.topology_epoch()
    }

    /// The owner of a virtual partition.
    pub fn owner_of_vp(&self, vp: VpId) -> NodeId {
        self.map.owner(vp)
    }

    /// The owner of a partition key — the end-to-end route
    /// `key -> VP -> owner`.
    pub fn owner_of_key(&self, key: &PartitionKey) -> NodeId {
        self.owner_of_vp(key.vp(self.map.vp_count()))
    }

    /// Adopt `map` if it is strictly newer than the held one.
    pub fn refresh(&mut self, map: PartitionMap) -> Refresh {
        if map.topology_epoch() > self.map.topology_epoch() {
            self.map = Arc::new(map);
            Refresh::Adopted
        } else {
            Refresh::Stale
        }
    }

    /// Verify a writer's ownership of a virtual partition against the held map.
    pub fn verify(&self, token: FenceToken, node: NodeId) -> Result<()> {
        self.map.verify_token(token, node)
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
    fn routes_key_to_a_member_node() {
        let set = nodes(0..5);
        let map = PartitionMap::build(&set, DEFAULT_VP_COUNT, 3, 0).unwrap();
        let router = Router::new(map);
        for i in 0..500u32 {
            let key = PartitionKey::from_str_key(&format!("order:{i}"));
            let owner = router.owner_of_key(&key);
            assert!(set.contains(&owner));
        }
    }

    #[test]
    fn end_to_end_route_matches_manual_vp_then_owner() {
        let set = nodes(0..4);
        let map = PartitionMap::build(&set, 256, 3, 0).unwrap();
        let router = Router::new(map.clone());
        let key = PartitionKey::from_str_key("user:99");
        let vp = key.vp(256);
        assert_eq!(router.owner_of_key(&key), map.owner(vp));
    }

    #[test]
    fn refresh_adopts_only_newer_maps() {
        let set = nodes(0..3);
        let mut router = Router::new(PartitionMap::build(&set, 128, 3, 0).unwrap());
        assert_eq!(router.topology_epoch(), 1);

        // Same epoch -> stale.
        let same = PartitionMap::build(&set, 128, 3, 0).unwrap();
        assert_eq!(router.refresh(same), Refresh::Stale);

        // Newer -> adopted.
        let mut newer = PartitionMap::build(&set, 128, 3, 0).unwrap();
        newer
            .commit_owner(VpId(0), NodeId::new(9), vec![NodeId::new(9)])
            .unwrap();
        assert_eq!(newer.topology_epoch(), 2);
        assert_eq!(router.refresh(newer), Refresh::Adopted);
        assert_eq!(router.topology_epoch(), 2);
        assert_eq!(router.owner_of_vp(VpId(0)), NodeId::new(9));

        // An older map after a newer one -> stale.
        let older = PartitionMap::build(&set, 128, 3, 0).unwrap();
        assert_eq!(router.refresh(older), Refresh::Stale);
        assert_eq!(router.topology_epoch(), 2);
    }

    #[test]
    fn colocated_keys_route_to_the_same_node() {
        let set = nodes(0..5);
        let router = Router::new(PartitionMap::build(&set, DEFAULT_VP_COUNT, 3, 0).unwrap());
        // An order and its items share the partition key -> same owner (ADR-007 §6.1).
        let order = PartitionKey::from_str_key("order:1234");
        let item = PartitionKey::from_str_key("order:1234");
        assert_eq!(router.owner_of_key(&order), router.owner_of_key(&item));

        // A bucketed child spreads to a (generally) different owner, and routing
        // is deterministic: the same bucket always yields the same route.
        let _ = router.owner_of_key(&order.bucketed(3));
        assert_eq!(
            router.owner_of_key(&order.bucketed(5)),
            router.owner_of_key(&order.bucketed(5))
        );
    }

    #[test]
    fn vp_mapping_is_independent_of_the_node_set() {
        // A key's VP depends only on the fixed vp_count, never on how many nodes
        // exist — so membership changes cannot re-hash keys (ADR-007).
        let key = PartitionKey::from_str_key("order:777");
        let a = Router::new(PartitionMap::build(&nodes(0..3), DEFAULT_VP_COUNT, 3, 0).unwrap());
        let b = Router::new(PartitionMap::build(&nodes(0..7), DEFAULT_VP_COUNT, 3, 0).unwrap());
        assert_eq!(key.vp(a.map().vp_count()), key.vp(b.map().vp_count()));
        // Both maps place that same VP id (owners may differ, the VP never does).
        let vp = key.vp(DEFAULT_VP_COUNT);
        let _ = a.owner_of_vp(vp);
        let _ = b.owner_of_vp(vp);
    }
}
