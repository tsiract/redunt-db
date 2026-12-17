//! Placement: choosing which node owns a virtual partition.
//!
//! The placement function answers *"given a VP and the current member set, which
//! node owns it?"*. It must be deterministic, need no global lock on the read
//! path, and move the **minimum** data when membership changes (ADR-007 §4).
//!
//! The default is **rendezvous (HRW) hashing**: `owner = argmax_i score(vp,
//! node_i)`. It needs no ring state, and adding one node to `N` moves exactly the
//! VPs that now pick the new node (~`1/(N+1)`), versus modulo's near-total remap.
//! Consistent hashing is the documented fallback; modulo is **disallowed**.

use crate::hash::hash2;
use crate::ids::{NodeId, VpId};

/// Tag separating owner-selection scores from replica-selection scores.
const TAG_OWNER: u64 = 0x00;
const TAG_REPLICA: u64 = 0x01;

/// The rendezvous (HRW) placement function, parameterised by a cluster seed.
///
/// The seed is a fixed, cluster-wide constant (from the control plane); changing
/// it re-scatters placement, so it is set once and recorded with the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rendezvous {
    seed: u64,
}

impl Rendezvous {
    /// Construct a placement function with an explicit cluster seed.
    pub const fn new(seed: u64) -> Self {
        Rendezvous { seed }
    }

    /// The cluster seed.
    pub const fn seed(self) -> u64 {
        self.seed
    }

    /// The rendezvous score of one `(vp, node)` pair.
    fn score(&self, vp: VpId, node: NodeId) -> u64 {
        hash2(u64::from(vp.0), node.0, self.seed, TAG_OWNER)
    }

    /// The owner of `vp` among `nodes`, or `None` when `nodes` is empty.
    ///
    /// Ties (equal scores) are broken deterministically by the larger node id, so
    /// the result is a pure function of `(vp, nodes, seed)`.
    pub fn owner(&self, vp: VpId, nodes: &[NodeId]) -> Option<NodeId> {
        let mut best: Option<(u64, NodeId)> = None;
        for &node in nodes {
            let score = self.score(vp, node);
            let cand = (score, node);
            match best {
                Some(current) if current >= cand => {}
                _ => best = Some(cand),
            }
        }
        best.map(|(_, node)| node)
    }

    /// The intended replica set for `vp`: up to `rf` distinct nodes with the
    /// highest scores, in score order (highest first).
    ///
    /// This is **placement intent only** — it records which nodes *should* host
    /// replicas of the VP. Replication itself (Raft log shipping, quorum acks) is
    /// WS8/M8 and is not implemented here.
    pub fn replicas(&self, vp: VpId, nodes: &[NodeId], rf: usize) -> Vec<NodeId> {
        let mut scored: Vec<(u64, NodeId)> = nodes
            .iter()
            .map(|&node| {
                let score = hash2(u64::from(vp.0), node.0, self.seed, TAG_REPLICA);
                (score, node)
            })
            .collect();
        // Descending by score, ties by larger node id for determinism.
        scored.sort_unstable_by(|a, b| b.cmp(a));
        scored.into_iter().take(rf).map(|(_, node)| node).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(range: std::ops::Range<u64>) -> Vec<NodeId> {
        range.map(NodeId::new).collect()
    }

    #[test]
    fn owner_is_deterministic_and_in_set() {
        let r = Rendezvous::default();
        let set = nodes(0..5);
        for vp in 0..200u32 {
            let a = r.owner(VpId(vp), &set);
            let b = r.owner(VpId(vp), &set);
            assert_eq!(a, b);
            assert!(set.contains(&a.unwrap()));
        }
    }

    #[test]
    fn empty_set_has_no_owner() {
        assert_eq!(Rendezvous::default().owner(VpId(0), &[]), None);
    }

    #[test]
    fn seed_changes_placement() {
        let set = nodes(0..5);
        let a = Rendezvous::new(0);
        let b = Rendezvous::new(1);
        let differing = (0..4096u32)
            .filter(|&vp| a.owner(VpId(vp), &set) != b.owner(VpId(vp), &set))
            .count();
        assert!(
            differing > 1000,
            "seed barely changed placement: {differing}"
        );
    }

    #[test]
    fn replicas_are_distinct_and_capped() {
        let r = Rendezvous::default();
        let set = nodes(0..5);
        let reps = r.replicas(VpId(7), &set, 3);
        assert_eq!(reps.len(), 3);
        let uniq: std::collections::BTreeSet<_> = reps.iter().copied().collect();
        assert_eq!(uniq.len(), 3);
        // The first replica is not necessarily the owner (different tag), but the
        // owner must be in the candidate set.
        assert!(set.contains(&r.owner(VpId(7), &set).unwrap()));

        // rf larger than the node set returns every node once.
        let all = r.replicas(VpId(7), &set, 99);
        assert_eq!(all.len(), set.len());
    }

    #[test]
    fn spread_is_reasonably_balanced() {
        // Rendezvous over many VPs should spread ownership near-uniformly.
        let r = Rendezvous::default();
        let set = nodes(0..8);
        let mut counts = std::collections::BTreeMap::new();
        for vp in 0..4096u32 {
            *counts
                .entry(r.owner(VpId(vp), &set).unwrap())
                .or_insert(0u32) += 1;
        }
        assert_eq!(counts.len(), 8);
        let mean = 4096.0 / 8.0;
        for (&node, &c) in &counts {
            let c = f64::from(c);
            assert!(
                c > mean * 0.7 && c < mean * 1.3,
                "node {node} owns {c} VPs (mean {mean})"
            );
        }
    }
}
