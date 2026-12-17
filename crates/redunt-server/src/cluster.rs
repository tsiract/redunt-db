//! Cross-node routing: VP-based forwarding in the server request path (WS7/P1.5b).
//!
//! This wires the M7 routing substrate ([`redunt_partition`]) into the running
//! server. A per-table request's table name is the **partition key**: it maps to a
//! fixed virtual partition (`hash % vp_count`, never `% node_count`) whose owner
//! is chosen by rendezvous placement over the cluster membership
//! ([`ClusterConfig`]). The owner is either this node — served locally on the
//! shard fast path — or a peer, in which case the request is forwarded over the
//! node transport ([`crate::node`]) and the peer's reply is returned unchanged.
//!
//! ## Correctness note
//!
//! The peer executes a forwarded request **locally** (against its own shards), it
//! does *not* re-route it. That is what makes forwarding loop-free: a request can
//! hop at most once, to the node the sender believes owns the partition. Cross-node
//! failover for a *stale* map is the next sub-phase (P1.5c); here every node is
//! configured with the same static membership, so all routers agree.

use std::collections::HashMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::Mutex;

use redunt_partition::{NodeId, PartitionKey, PartitionMap, Router, DEFAULT_VP_COUNT};

use crate::config::ClusterConfig;
use crate::node::{NodeClient, NodeError};
use crate::protocol::{self, ErrorCode, ProtocolError, Request, Response};

/// The cluster-wide rendezvous seed (ADR-007 §4). Fixed and shared by every node
/// so the same membership yields the same `vp -> owner` map everywhere; it is not
/// a per-node value.
const CLUSTER_SEED: u64 = 0;

/// One peer: its node-transport address and a lazily-established, reused
/// connection. The connection is dropped on any error so the next call reconnects
/// rather than reusing a broken socket.
struct PeerLink {
    addr: SocketAddr,
    conn: Mutex<Option<NodeClient>>,
}

/// This node's cluster view: the routing map plus the configured peer links.
pub struct Cluster {
    node_id: NodeId,
    router: Router,
    links: HashMap<NodeId, PeerLink>,
}

impl Cluster {
    /// Build the router from the configured membership (`{node_id} ∪ peers`) and
    /// the peer links. Fails only if the membership cannot be placed (an empty
    /// member set, which cannot happen because `node_id` is always a member).
    pub fn new(config: &ClusterConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let mut members = vec![config.node_id];
        members.extend(config.peers.iter().map(|(id, _)| *id));
        members.sort_by_key(|node| node.get());
        members.dedup();
        let map = PartitionMap::build(
            &members,
            DEFAULT_VP_COUNT,
            config.replication_factor,
            CLUSTER_SEED,
        )?;
        let links = config
            .peers
            .iter()
            .map(|(id, addr)| {
                (
                    *id,
                    PeerLink {
                        addr: *addr,
                        conn: Mutex::new(None),
                    },
                )
            })
            .collect();
        Ok(Cluster {
            node_id: config.node_id,
            router: Router::new(map),
            links,
        })
    }

    /// This node's identity.
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// The number of configured peers.
    pub fn peer_count(&self) -> usize {
        self.links.len()
    }

    /// The node that owns `table`'s partition — the end-to-end route
    /// `table -> VP -> owner`.
    pub fn owner_of(&self, table: &str) -> NodeId {
        self.router
            .owner_of_key(&PartitionKey::from_str_key(table))
    }

    /// Whether `node` is this node.
    pub fn is_self(&self, node: NodeId) -> bool {
        node == self.node_id
    }

    /// Forward `request` to the peer `node` and return its response. On any
    /// transport, framing, or peer error the reply is a typed
    /// [`Response::Error`] rather than a panic — a forwarding failure must look
    /// like a request failure, never take the process down.
    pub fn forward(&self, node: NodeId, request: Request) -> Response {
        let Some(link) = self.links.get(&node) else {
            return Response::Error {
                code: ErrorCode::Internal as u16,
                message: format!("node {} is not a configured peer", node.get()),
            };
        };
        let payload = protocol::encode_request(&request);
        let mut guard = link
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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

    fn config(node: u64, peers: Vec<(NodeId, SocketAddr)>) -> ClusterConfig {
        ClusterConfig {
            node_id: NodeId::new(node),
            node_bind: None,
            peers,
            replication_factor: 3,
        }
    }

    #[test]
    fn a_single_node_owns_every_table() {
        let cluster = Cluster::new(&config(1, vec![])).unwrap();
        assert_eq!(cluster.peer_count(), 0);
        for name in ["users", "orders", "t", ""] {
            assert_eq!(cluster.owner_of(name), NodeId::new(1));
            assert!(cluster.is_self(cluster.owner_of(name)));
        }
    }

    #[test]
    fn owners_are_members_and_match_a_direct_map() {
        let peers = vec![
            (NodeId::new(2), "127.0.0.1:9102".parse().unwrap()),
            (NodeId::new(3), "127.0.0.1:9103".parse().unwrap()),
        ];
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
