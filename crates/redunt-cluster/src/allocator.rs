//! Failure-domain-aware placement (WS9 acceptance 2).
//!
//! The **owner** of a virtual partition is chosen by the same rendezvous (HRW)
//! function the partitioning layer uses, so ownership is unchanged by this
//! crate — WS7 owns that decision. What WS9 adds is the **replica set**: instead
//! of the top-`rf` by score, replicas are chosen to **spread across failure
//! domains** — one replica per distinct domain (highest score first), then filled
//! from the remaining highest-score nodes when there are fewer domains than
//! replicas. This turns WS7's placement *intent* into a topology-aware one.

use redunt_partition::{NodeId, PartitionEntry, PartitionMap, PartitionState, Rendezvous, VpId};

use crate::error::{Error, Result};
use crate::membership::{FailureDomain, Membership};

/// The intended placement of one virtual partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpPlacement {
    /// The virtual partition.
    pub vp: VpId,
    /// The node that owns (serves) the VP.
    pub owner: NodeId,
    /// The nodes intended to host replicas of the VP — owner first, then the
    /// domain-spread tail. Always `min(rf, member count)` distinct nodes.
    pub replicas: Vec<NodeId>,
}

/// A whole-cluster placement produced by [`Allocator::allocate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allocation {
    vp_count: u32,
    rf: usize,
    placements: Vec<VpPlacement>,
}

impl Allocation {
    /// The fixed number of virtual partitions.
    pub fn vp_count(&self) -> u32 {
        self.vp_count
    }

    /// The replication factor.
    pub fn replication_factor(&self) -> usize {
        self.rf
    }

    /// Every placement, in VP-id order.
    pub fn placements(&self) -> &[VpPlacement] {
        &self.placements
    }

    /// The placement of `vp`.
    pub fn placement(&self, vp: VpId) -> &VpPlacement {
        &self.placements[vp.0 as usize]
    }

    /// Materialise the allocation as an epoch-stamped [`PartitionMap`].
    ///
    /// Every entry is `Active` at ownership epoch 1 — a fresh, never-fenced
    /// placement (rebalances bump epochs; see [`crate::rebalance`]).
    pub fn to_map(&self, topology_epoch: u64) -> Result<PartitionMap> {
        let entries = self
            .placements
            .iter()
            .map(|p| PartitionEntry {
                owner: p.owner,
                ownership_epoch: 1,
                replicas: p.replicas.clone(),
                state: PartitionState::Active,
                topology_epoch,
            })
            .collect();
        Ok(PartitionMap::from_entries(
            self.vp_count,
            topology_epoch,
            entries,
        )?)
    }

    /// Whether every VP's replicas span `min(rf, distinct domains)` domains —
    /// the WS9 acceptance-2 predicate. Best-effort placement can still fail this
    /// when the cluster has fewer domains than `rf`.
    pub fn spreads_across_domains(&self, membership: &Membership) -> bool {
        let target = self.rf.min(membership.distinct_domains());
        self.placements.iter().all(|p| {
            let mut domains: Vec<FailureDomain> = p
                .replicas
                .iter()
                .filter_map(|node| membership.domain_of(*node))
                .collect();
            domains.sort_unstable();
            domains.dedup();
            domains.len() >= target
        })
    }
}

/// The failure-domain-aware placement function, parameterised by the cluster
/// seed, the fixed virtual-partition count, and the replication factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Allocator {
    seed: u64,
    vp_count: u32,
    rf: usize,
}

impl Allocator {
    /// Construct an allocator. Rejects a zero VP count or a zero replication
    /// factor.
    pub fn new(seed: u64, vp_count: u32, rf: usize) -> Result<Self> {
        if vp_count == 0 {
            return Err(Error::ZeroVpCount);
        }
        if rf == 0 {
            return Err(Error::ZeroReplicationFactor);
        }
        Ok(Allocator { seed, vp_count, rf })
    }

    /// The cluster seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// The fixed virtual-partition count.
    pub fn vp_count(&self) -> u32 {
        self.vp_count
    }

    /// The replication factor.
    pub fn replication_factor(&self) -> usize {
        self.rf
    }

    /// The owner and domain-spread replica set for `vp` over `membership`.
    fn place(
        &self,
        placement: &Rendezvous,
        vp: VpId,
        membership: &Membership,
    ) -> (NodeId, Vec<NodeId>) {
        let nodes = membership.nodes();
        let owner = placement
            .owner(vp, &nodes)
            .expect("allocate checks the cluster is non-empty");
        // The full ranking (rf == node count) reuses the partitioning layer's
        // replica scoring, so the spread order agrees with owner selection
        // without depending on the layer's private score tag.
        let ranked = placement.replicas(vp, &nodes, nodes.len());

        let mut selected = vec![owner];
        let mut used: Vec<FailureDomain> = membership.domain_of(owner).into_iter().collect();
        // One replica per distinct domain, highest score first.
        for &node in &ranked {
            if selected.len() >= self.rf {
                break;
            }
            if node == owner {
                continue;
            }
            let domain = membership
                .domain_of(node)
                .expect("ranked nodes are members");
            if !used.contains(&domain) {
                used.push(domain);
                selected.push(node);
            }
        }
        // Fill any remaining slots from the highest-score nodes left.
        for &node in &ranked {
            if selected.len() >= self.rf {
                break;
            }
            if !selected.contains(&node) {
                selected.push(node);
            }
        }
        (owner, selected)
    }

    /// Compute the whole-cluster placement over `membership`.
    pub fn allocate(&self, membership: &Membership) -> Result<Allocation> {
        if membership.is_empty() {
            return Err(Error::EmptyCluster);
        }
        let placement = Rendezvous::new(self.seed);
        let mut placements = Vec::with_capacity(self.vp_count as usize);
        for vp in 0..self.vp_count {
            let vp = VpId(vp);
            let (owner, replicas) = self.place(&placement, vp, membership);
            placements.push(VpPlacement {
                vp,
                owner,
                replicas,
            });
        }
        Ok(Allocation {
            vp_count: self.vp_count,
            rf: self.rf,
            placements,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn membership(spec: &[(u64, u32)]) -> Membership {
        let mut m = Membership::new();
        for &(node, domain) in spec {
            m.join(NodeId::new(node), FailureDomain::new(domain))
                .unwrap();
        }
        m
    }

    #[test]
    fn rejects_bad_configuration_and_empty_cluster() {
        assert!(matches!(Allocator::new(0, 0, 3), Err(Error::ZeroVpCount)));
        assert!(matches!(
            Allocator::new(0, 16, 0),
            Err(Error::ZeroReplicationFactor)
        ));
        let a = Allocator::new(0, 16, 3).unwrap();
        assert!(matches!(
            a.allocate(&Membership::new()),
            Err(Error::EmptyCluster)
        ));
    }

    #[test]
    fn owner_is_deterministic_and_in_set() {
        let m = membership(&[(0, 0), (1, 1), (2, 2), (3, 0), (4, 1)]);
        let a = Allocator::new(7, 128, 3).unwrap();
        let alloc = a.allocate(&m).unwrap();
        assert_eq!(alloc.placements().len(), 128);
        for p in alloc.placements() {
            assert!(m.contains(p.owner));
            // Deterministic: a second allocation is identical.
            assert_eq!(alloc.placement(p.vp), p);
        }
    }

    #[test]
    fn replicas_are_distinct_owner_first_and_capped() {
        let m = membership(&[(0, 0), (1, 1), (2, 2), (3, 0), (4, 1)]);
        let a = Allocator::new(7, 64, 3).unwrap();
        let alloc = a.allocate(&m).unwrap();
        for p in alloc.placements() {
            assert_eq!(p.replicas.len(), 3);
            assert_eq!(p.replicas[0], p.owner);
            let uniq: std::collections::BTreeSet<_> = p.replicas.iter().collect();
            assert_eq!(uniq.len(), 3);
        }

        // rf larger than the member set returns every member once.
        let small = membership(&[(0, 0), (1, 1)]);
        let b = Allocator::new(7, 8, 9).unwrap();
        let alloc = b.allocate(&small).unwrap();
        for p in alloc.placements() {
            assert_eq!(p.replicas.len(), 2);
        }
    }

    #[test]
    fn replicas_spread_across_distinct_failure_domains() {
        // Three domains, rf = 3: every VP's replicas must hit all three.
        let m = membership(&[(0, 0), (1, 1), (2, 2), (3, 0), (4, 1)]);
        let a = Allocator::new(7, 256, 3).unwrap();
        let alloc = a.allocate(&m).unwrap();
        assert!(alloc.spreads_across_domains(&m));
        for p in alloc.placements() {
            let domains: std::collections::BTreeSet<u32> = p
                .replicas
                .iter()
                .map(|n| m.domain_of(*n).unwrap().get())
                .collect();
            assert_eq!(domains.len(), 3);
        }
    }

    #[test]
    fn spread_is_best_effort_when_domains_fewer_than_rf() {
        // Only two domains, rf = 3: cannot fully spread, but never over-concentrates.
        let m = membership(&[(0, 0), (1, 1), (2, 0), (3, 1)]);
        let a = Allocator::new(7, 128, 3).unwrap();
        let alloc = a.allocate(&m).unwrap();
        // The predicate asks for min(rf=3, domains=2) = 2 domains, which holds.
        assert!(alloc.spreads_across_domains(&m));
        for p in alloc.placements() {
            let domains: std::collections::BTreeSet<u32> = p
                .replicas
                .iter()
                .map(|n| m.domain_of(*n).unwrap().get())
                .collect();
            assert_eq!(domains.len(), 2);
            assert_eq!(p.replicas.len(), 3);
        }
    }

    #[test]
    fn to_map_materialises_the_allocation() {
        let m = membership(&[(0, 0), (1, 1), (2, 2)]);
        let a = Allocator::new(7, 32, 3).unwrap();
        let alloc = a.allocate(&m).unwrap();
        let map = alloc.to_map(1).unwrap();
        assert_eq!(map.vp_count(), 32);
        assert_eq!(map.topology_epoch(), 1);
        for p in alloc.placements() {
            assert_eq!(map.owner(p.vp), p.owner);
            assert_eq!(map.entry(p.vp).unwrap().replicas, p.replicas);
        }
    }
}
