//! Cluster membership: the control plane's view of who is in the cluster and
//! which **failure domain** each node sits in (ADR-007 §3.5).
//!
//! A failure domain is the unit of correlated failure — a rack, availability
//! zone, or region. Replica placement spreads across domains so that losing one
//! domain cannot take a replica quorum (WS9 acceptance 2). Membership is kept
//! sorted by node id so the set is a deterministic function of its history, and
//! every mutation bumps the membership [`epoch`](Membership::epoch) so a stale
//! membership view can be told apart from the current one.

use redunt_partition::NodeId;

use crate::error::{Error, Result};

/// A failure domain — a rack, availability zone, or region whose failure is
/// correlated. The number is opaque; domains are only compared for equality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FailureDomain(pub u32);

impl FailureDomain {
    /// Construct a failure domain from its opaque id.
    pub const fn new(id: u32) -> Self {
        FailureDomain(id)
    }

    /// The raw numeric id.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for FailureDomain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "domain-{}", self.0)
    }
}

/// A cluster member: a node and the failure domain it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Member {
    /// The member node.
    pub node: NodeId,
    /// The failure domain the node sits in.
    pub domain: FailureDomain,
}

/// The authoritative membership set, ordered by node id.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Membership {
    members: Vec<Member>,
    epoch: u64,
}

impl Membership {
    /// An empty membership at epoch 0.
    pub fn new() -> Self {
        Membership {
            members: Vec::new(),
            epoch: 0,
        }
    }

    /// The membership epoch — bumped by every join/leave so a stale view is
    /// detectable.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The members, sorted by node id.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The number of members.
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Whether the cluster has no members.
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// The member node ids, sorted.
    pub fn nodes(&self) -> Vec<NodeId> {
        self.members.iter().map(|m| m.node).collect()
    }

    /// Whether `node` is a member.
    pub fn contains(&self, node: NodeId) -> bool {
        self.members.iter().any(|m| m.node == node)
    }

    /// The failure domain of `node`, if it is a member.
    pub fn domain_of(&self, node: NodeId) -> Option<FailureDomain> {
        self.members
            .iter()
            .find(|m| m.node == node)
            .map(|m| m.domain)
    }

    /// The number of distinct failure domains in use — the cap on how widely
    /// replicas can be spread.
    pub fn distinct_domains(&self) -> usize {
        let mut domains: Vec<FailureDomain> = self.members.iter().map(|m| m.domain).collect();
        domains.sort_unstable();
        domains.dedup();
        domains.len()
    }

    /// Add `node` in `domain`, bumping the membership epoch. Fails if `node` is
    /// already a member.
    pub fn join(&mut self, node: NodeId, domain: FailureDomain) -> Result<()> {
        if self.contains(node) {
            return Err(Error::DuplicateNode { node });
        }
        let pos = self.members.partition_point(|m| m.node < node);
        self.members.insert(pos, Member { node, domain });
        self.epoch += 1;
        Ok(())
    }

    /// Remove `node`, bumping the membership epoch. Fails if `node` is not a
    /// member, or if it is the last member (which would leave the cluster with
    /// no owner for any virtual partition).
    pub fn leave(&mut self, node: NodeId) -> Result<()> {
        let idx = self
            .members
            .iter()
            .position(|m| m.node == node)
            .ok_or(Error::UnknownNode { node })?;
        if self.members.len() == 1 {
            return Err(Error::LastMember { node });
        }
        self.members.remove(idx);
        self.epoch += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: u64) -> NodeId {
        NodeId::new(id)
    }

    #[test]
    fn join_keeps_members_sorted_and_bumps_epoch() {
        let mut m = Membership::new();
        assert!(m.is_empty());
        m.join(n(3), FailureDomain::new(0)).unwrap();
        m.join(n(1), FailureDomain::new(1)).unwrap();
        m.join(n(2), FailureDomain::new(0)).unwrap();
        assert_eq!(m.nodes(), vec![n(1), n(2), n(3)]);
        assert_eq!(m.epoch(), 3);
        assert_eq!(m.len(), 3);
        assert!(m.contains(n(2)));
        assert_eq!(m.domain_of(n(2)), Some(FailureDomain::new(0)));
        assert_eq!(m.domain_of(n(9)), None);
        assert_eq!(m.distinct_domains(), 2);
    }

    #[test]
    fn join_rejects_duplicates_and_leave_rejects_strangers() {
        let mut m = Membership::new();
        m.join(n(1), FailureDomain::new(0)).unwrap();
        assert!(matches!(
            m.join(n(1), FailureDomain::new(1)),
            Err(Error::DuplicateNode { .. })
        ));
        assert!(matches!(m.leave(n(2)), Err(Error::UnknownNode { .. })));
    }

    #[test]
    fn leave_refuses_to_empty_the_cluster() {
        let mut m = Membership::new();
        m.join(n(1), FailureDomain::new(0)).unwrap();
        assert!(matches!(m.leave(n(1)), Err(Error::LastMember { .. })));
        assert_eq!(m.len(), 1);

        m.join(n(2), FailureDomain::new(1)).unwrap();
        m.leave(n(1)).unwrap();
        assert_eq!(m.nodes(), vec![n(2)]);
    }
}
