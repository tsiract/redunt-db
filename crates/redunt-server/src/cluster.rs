//! Cross-node routing: VP-based forwarding in the server request path, driven by
//! the cluster control plane (WS7/WS9, P1.5b–P1.5c).
//!
//! This wires the M7 routing substrate ([`redunt_partition`]) and the M9 control
//! plane ([`redunt_cluster`]) into the running server. A per-table request's table
//! name is the **partition key**: it maps to a fixed virtual partition
//! (`hash % vp_count`, never `% node_count`) whose owner is chosen by rendezvous
//! placement over the cluster membership ([`ClusterConfig`]). The owner is either
//! this node — served locally on the shard fast path — or a peer, in which case
//! the request is forwarded over the node transport ([`crate::node`]) and the
//! peer's reply is returned unchanged.
//!
//! ## The control plane drives placement (P1.5c)
//!
//! Placement is **not** computed ad-hoc here. On boot the node builds a
//! [`ControlPlane`] from its configured membership — each member in its own
//! failure domain, so the allocator's replica sets **spread across domains** — and
//! the hot path reads only the immutable map snapshot the control plane publishes
//! ([`ControlPlane::view`]) through a [`Router`]. The control plane stays **off the
//! write path**: [`Cluster::owner_of`] never contacts it; a membership change is a
//! rare, planned [`Rebalance`] driven through [`Cluster::rebalance`], which installs
//! the new map and has the router adopt the strictly-newer snapshot. A stale map
//! can never roll routing backwards ([`Router::refresh`] adopts only a newer
//! `topology_epoch`) and a relocated VP's old owner is fenced by its bumped
//! ownership epoch.
//!
//! ## Correctness note
//!
//! The peer executes a forwarded request **locally** (against its own shards), it
//! does *not* re-route it. That is what makes forwarding loop-free: a request can
//! hop at most once, to the node the sender believes owns the partition. Every node
//! is configured with the same static membership, so all routers agree.

use std::collections::HashMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};

use redunt_cluster::{ControlPlane, FailureDomain, Rebalance};
use redunt_partition::{NodeId, PartitionKey, PartitionMap, Refresh, Router, DEFAULT_VP_COUNT};

use crate::config::ClusterConfig;
use crate::node::{NodeClient, NodeError};
use crate::protocol::{self, ErrorCode, ProtocolError, Request, Response};

/// The cluster-wide rendezvous seed (ADR-007 §4). Fixed and shared by every node
/// so the same membership yields the same `vp -> owner` map everywhere; it is not
/// a per-node value.
const CLUSTER_SEED: u64 = 0;

/// The default failure domain of a node: the node's own identity, so by default
/// every node is its own domain and a replica set spreads across distinct nodes.
/// Domains are opaque and only compared for equality; node ids are small
/// control-plane identifiers that fit a `u32`.
fn default_domain(node: NodeId) -> FailureDomain {
    FailureDomain::new(node.get() as u32)
}

/// One peer: its node-transport address and a lazily-established, reused
/// connection. The connection is dropped on any error so the next call reconnects
/// rather than reusing a broken socket. Held behind an [`Arc`] so the request path
/// can clone the link and drop the map lock before doing blocking IO.
struct PeerLink {
    addr: SocketAddr,
    conn: Mutex<Option<NodeClient>>,
}

/// This node's cluster view: the routing map the control plane publishes (read
/// through a [`Router`] cache), the control plane that owns placement, and the
/// configured peer links.
pub struct Cluster {
    node_id: NodeId,
    /// The routing cache: the immutable map snapshot the hot path reads. Swapped
    /// only when a strictly-newer snapshot is adopted.
    router: RwLock<Router>,
    /// The control plane: authoritative membership + placement. Consulted only to
    /// plan/apply a rebalance, never on the write path.
    control: Mutex<ControlPlane>,
    /// Configured peer endpoints, keyed by node id.
    links: RwLock<HashMap<NodeId, Arc<PeerLink>>>,
}

impl Cluster {
    /// Build the control plane and router from the configured membership
    /// (`{node_id} ∪ peers`) and the peer links. Fails only if the membership
    /// cannot be placed (an empty member set, which cannot happen because
    /// `node_id` is always a member) or a node id cannot become a failure domain.
    pub fn new(config: &ClusterConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let mut members = vec![config.node_id];
        members.extend(config.peers.iter().map(|(id, _)| *id));
        members.sort_by_key(|node| node.get());
        members.dedup();
        let placement: Vec<(NodeId, FailureDomain)> = members
            .iter()
            .map(|&node| (node, default_domain(node)))
            .collect();
        let control = ControlPlane::bootstrap(
            CLUSTER_SEED,
            DEFAULT_VP_COUNT,
            config.replication_factor,
            &placement,
        )?;
        let router = Router::new(control.view());
        let links = config
            .peers
            .iter()
            .map(|(id, addr)| {
                (
                    *id,
                    Arc::new(PeerLink {
                        addr: *addr,
                        conn: Mutex::new(None),
                    }),
                )
            })
            .collect();
        Ok(Cluster {
            node_id: config.node_id,
            router: RwLock::new(router),
            control: Mutex::new(control),
            links: RwLock::new(links),
        })
    }

    /// This node's identity.
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// The number of configured peers.
    pub fn peer_count(&self) -> usize {
        rlock(&self.links).len()
    }

    /// The topology epoch of the routing map this node is currently routing on.
    pub fn topology_epoch(&self) -> u64 {
        rlock(&self.router).topology_epoch()
    }

    /// A copy of the routing map currently held — the immutable snapshot the hot
    /// path routes by.
    pub fn map(&self) -> PartitionMap {
        rlock(&self.router).map().clone()
    }

    /// The node that owns `table`'s partition — the end-to-end route
    /// `table -> VP -> owner`.
    pub fn owner_of(&self, table: &str) -> NodeId {
        rlock(&self.router).owner_of_key(&PartitionKey::from_str_key(table))
    }

    /// Whether `node` is this node.
    pub fn is_self(&self, node: NodeId) -> bool {
        node == self.node_id
    }

    /// Plan a node join without mutating the live map (the control-plane entry
    /// point to a rebalance). The joining node is placed in its own failure
    /// domain. The plan must be driven to completion and applied with
    /// [`Cluster::rebalance`].
    pub fn plan_join(&self, node: NodeId) -> Result<Rebalance, redunt_cluster::Error> {
        mlock(&self.control).plan_join(node, default_domain(node))
    }

    /// Plan a node leave without mutating the live map.
    pub fn plan_leave(&self, node: NodeId) -> Result<Rebalance, redunt_cluster::Error> {
        mlock(&self.control).plan_leave(node)
    }

    /// Drive a planned rebalance to completion and adopt its placement: run every
    /// VP migration through its ordered lifecycle (snapshot → catch-up → epoch
    /// bump → activate → retire), install the target map in the control plane,
    /// have the router adopt the strictly-newer snapshot, and drop the peer links
    /// of departed members.
    ///
    /// This is the only path that moves ownership, so it is deliberately a rare,
    /// planned operation — never the write path. The router adopts the new map
    /// only because its `topology_epoch` is strictly newer, so a concurrent
    /// stale view cannot roll routing backwards.
    pub fn rebalance(&self, rebalance: &mut Rebalance) -> Result<(), redunt_cluster::Error> {
        rebalance.run();
        let (view, members) = {
            let mut control = mlock(&self.control);
            control.apply(rebalance)?;
            (control.view(), control.membership().nodes())
        };
        wlock(&self.router).refresh(view);
        wlock(&self.links).retain(|node, _| members.contains(node));
        Ok(())
    }

    /// Adopt an externally-produced map snapshot if it is strictly newer than the
    /// one held (the seam through which a streamed control-plane map arrives). A
    /// same-or-older snapshot is ignored.
    pub fn refresh(&self, view: PartitionMap) -> Refresh {
        wlock(&self.router).refresh(view)
    }

    /// Forward `request` to the peer `node` and return its response. On any
    /// transport, framing, or peer error the reply is a typed
    /// [`Response::Error`] rather than a panic — a forwarding failure must look
    /// like a request failure, never take the process down.
    pub fn forward(&self, node: NodeId, request: Request) -> Response {
        // Clone the link and release the map lock before the blocking IO below.
        let link = match rlock(&self.links).get(&node) {
            Some(link) => Arc::clone(link),
            None => {
                return Response::Error {
                    code: ErrorCode::Internal as u16,
                    message: format!("node {} is not a configured peer", node.get()),
                };
            }
        };
        let payload = protocol::encode_request(&request);
        let mut guard = mlock(&link.conn);
        if guard.is_none() {
            match NodeClient::connect(self.node_id, link.addr) {
                Ok(client) => *guard = Some(client),
                Err(err) => return forward_error(node, &err),
            }
        }
        let client = guard.as_mut().expect("connection established above");
        match client.forward(payload) {
            Ok(bytes) => match decode_response(&bytes) {
                Ok(response) => response,
                Err(err) => Response::Error {
                    code: ErrorCode::Internal as u16,
                    message: format!("malformed reply from node {}: {err}", node.get()),
                },
            },
            Err(err) => {
                // Drop the broken connection so the next call reconnects.
                *guard = None;
                forward_error(node, &err)
            }
        }
    }
}

/// Read a shared lock, recovering the guard if a prior holder panicked (the
/// protected state is a plain snapshot, so a poisoned lock is still sound to use).
fn rlock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Take a shared lock's write guard, recovering from poisoning.
fn wlock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Lock a mutex, recovering the guard if a prior holder panicked.
fn mlock<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Build the error response for a failed forward.
fn forward_error(node: NodeId, err: &NodeError) -> Response {
    Response::Error {
        code: ErrorCode::Internal as u16,
        message: format!("forward to node {} failed: {err}", node.get()),
    }
}

/// Decode a framed [`Response`] produced by a peer.
fn decode_response(bytes: &[u8]) -> Result<Response, ProtocolError> {
    match protocol::read_response(&mut Cursor::new(bytes))? {
        Some(response) => Ok(response),
        None => Err(ProtocolError::Malformed {
            what: "forwarded response",
        }),
    }
}

/// Decode a peer-forwarded [`Request`] payload. This is the server-side half of
/// [`Cluster::forward`]: the node listener hands the payload here, executes it
/// locally, and encodes the reply.
pub(crate) fn decode_forwarded_request(bytes: &[u8]) -> Result<Request, ProtocolError> {
    match protocol::read_request(&mut Cursor::new(bytes))? {
        Some(request) => Ok(request),
        None => Err(ProtocolError::Malformed {
            what: "forwarded request",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_partition::VpId;
    use std::collections::BTreeSet;

    fn config(node: u64, peers: Vec<(NodeId, SocketAddr)>) -> ClusterConfig {
        ClusterConfig {
            node_id: NodeId::new(node),
            node_bind: None,
            peers,
            replication_factor: 3,
        }
    }

    fn peer(id: u64, port: u16) -> (NodeId, SocketAddr) {
        (
            NodeId::new(id),
            format!("127.0.0.1:{port}").parse().unwrap(),
        )
    }

    #[test]
    fn a_single_node_owns_every_table() {
        let cluster = Cluster::new(&config(1, vec![])).unwrap();
        assert_eq!(cluster.peer_count(), 0);
        assert_eq!(cluster.topology_epoch(), 1);
        for name in ["users", "orders", "t", ""] {
            assert_eq!(cluster.owner_of(name), NodeId::new(1));
            assert!(cluster.is_self(cluster.owner_of(name)));
        }
    }

    #[test]
    fn owners_are_members_and_match_a_direct_map() {
        let peers = vec![peer(2, 9102), peer(3, 9103)];
        let cluster = Cluster::new(&config(1, peers)).unwrap();
        let members = [NodeId::new(1), NodeId::new(2), NodeId::new(3)];
        let map = PartitionMap::build(&members, DEFAULT_VP_COUNT, 3, CLUSTER_SEED).unwrap();

        let mut saw_remote = false;
        for i in 0..2000u32 {
            let name = format!("table-{i}");
            let owner = cluster.owner_of(&name);
            assert!(members.contains(&owner), "owner {owner} is not a member");
            // The route matches an independent key -> VP -> owner computation.
            let vp = PartitionKey::from_str_key(&name).vp(DEFAULT_VP_COUNT);
            assert_eq!(owner, map.owner(vp));
            if !cluster.is_self(owner) {
                saw_remote = true;
            }
        }
        assert!(saw_remote, "with 2 peers, some tables must map to a peer");
    }

    #[test]
    fn placement_comes_from_the_control_plane_and_spreads_replicas() {
        let cluster = Cluster::new(&config(1, vec![peer(2, 9102), peer(3, 9103)])).unwrap();
        assert_eq!(cluster.topology_epoch(), 1);
        let map = cluster.map();
        assert_eq!(map.vp_count(), DEFAULT_VP_COUNT);
        let members = [NodeId::new(1), NodeId::new(2), NodeId::new(3)];
        for vp in 0..DEFAULT_VP_COUNT {
            let vp = VpId(vp);
            assert!(members.contains(&map.owner(vp)));
            // Each node is its own failure domain, so the rf=3 replica set spans
            // three distinct domains — the WS9 acceptance-2 predicate.
            let replicas: BTreeSet<NodeId> =
                map.entry(vp).unwrap().replicas.iter().copied().collect();
            assert_eq!(replicas.len(), 3, "replicas must spread across 3 domains");
        }
    }

    #[test]
    fn leaving_a_member_reroutes_and_fences_the_old_owner() {
        let cluster = Cluster::new(&config(1, vec![peer(2, 9102), peer(3, 9103)])).unwrap();
        let before = cluster.map();
        let victim = NodeId::new(3);

        // Tables the departing node currently owns.
        let mut victim_tables = Vec::new();
        for i in 0..5000u32 {
            let name = format!("t-{i}");
            if cluster.owner_of(&name) == victim {
                victim_tables.push(name);
            }
        }
        assert!(!victim_tables.is_empty(), "node 3 must own some tables");

        let mut plan = cluster.plan_leave(victim).unwrap();
        assert!(plan.to_epoch() > plan.from_epoch());
        cluster.rebalance(&mut plan).unwrap();

        // The router adopted the strictly-newer map, and the departed member's
        // endpoint is gone.
        assert_eq!(cluster.topology_epoch(), before.topology_epoch() + 1);
        assert_eq!(cluster.peer_count(), 1);

        let after = cluster.map();
        for name in &victim_tables {
            // Routing no longer sends these tables to the departed node.
            assert_ne!(cluster.owner_of(name), victim);
            // The moved VP's old owner is fenced: its bumped ownership epoch
            // rejects the ex-owner and accepts the new one.
            let vp = PartitionKey::from_str_key(name).vp(after.vp_count());
            let old_epoch = before.ownership_epoch(vp);
            assert_eq!(after.ownership_epoch(vp), old_epoch + 1);
            assert!(after.verify_owner(vp, victim, old_epoch).is_err());
            after
                .verify_owner(vp, after.owner(vp), after.ownership_epoch(vp))
                .unwrap();
        }
    }

    #[test]
    fn a_stale_snapshot_is_ignored_and_a_newer_one_is_adopted() {
        let cluster = Cluster::new(&config(1, vec![])).unwrap();
        assert_eq!(cluster.topology_epoch(), 1);

        // A snapshot at the same epoch is stale: routing does not move.
        assert_eq!(cluster.refresh(cluster.map()), Refresh::Stale);
        assert_eq!(cluster.topology_epoch(), 1);

        // A strictly newer snapshot is adopted.
        let mut newer = cluster.map();
        newer
            .commit_owner(VpId(0), NodeId::new(7), vec![NodeId::new(7)])
            .unwrap();
        assert_eq!(cluster.refresh(newer), Refresh::Adopted);
        assert_eq!(cluster.topology_epoch(), 2);
        assert_eq!(cluster.map().owner(VpId(0)), NodeId::new(7));

        // An older snapshot after a newer one cannot roll routing backwards.
        let older =
            PartitionMap::build(&[NodeId::new(1)], DEFAULT_VP_COUNT, 3, CLUSTER_SEED).unwrap();
        assert_eq!(cluster.refresh(older), Refresh::Stale);
        assert_eq!(cluster.topology_epoch(), 2);
        assert_eq!(cluster.map().owner(VpId(0)), NodeId::new(7));
    }

    #[test]
    fn forwarding_to_an_unconfigured_peer_is_a_typed_error() {
        let cluster = Cluster::new(&config(1, vec![])).unwrap();
        match cluster.forward(NodeId::new(9), Request::Ping) {
            Response::Error { code, message } => {
                assert_eq!(code, ErrorCode::Internal as u16);
                assert!(message.contains("not a configured peer"));
            }
            other => panic!("expected error, got {other:?}"),
        }
    }
}
