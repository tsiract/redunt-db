//! Node-to-node transport (WS6/P1.5): the multi-node messaging layer.
//!
//! The substrate the rest of P1.5 is built on. It is a small, **synchronous**
//! RPC between ReduntDB nodes, framed with the same `len || crc32 || body` header
//! as the client wire ([`crate::protocol`]). Later sub-phases ride it: VP-based
//! cross-node routing forwards a client request to the node that owns the target
//! partition (P1.5b), and the replication / control-plane RPCs use the same
//! transport (P1.5c/P1.5d).
//!
//! ## Model (ADR-008)
//!
//! Consistent with the shard-per-core, shared-nothing runtime, the transport is
//! **synchronous**: a caller blocks for the peer's reply and no async runtime is
//! involved. A [`NodeListener`] serves each peer connection on a dedicated
//! thread; the peer set is the cluster membership — small and bounded — so this
//! is not an unbounded thread-per-connection model. A [`NodeClient`] holds one
//! connection to a peer and reuses it for every call.
//!
//! Payloads carried by [`NodeRequest::Forward`] are **opaque byte blobs**: the
//! transport never interprets a forwarded message (that is the caller's
//! contract), so it stays independent of the client protocol's message set.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use redunt_core::codec::{read_uvarint, write_uvarint};
use redunt_partition::NodeId;
use tracing::{debug, warn};

use crate::protocol::{self, ProtocolError};

/// Node-message kinds. A distinct namespace from the client protocol's kinds:
/// node and client messages never share a connection, so the numbering cannot
/// collide in practice, and keeping the ranges apart makes that explicit.
const KIND_NODE_PING: u8 = 0xE0;
const KIND_NODE_PONG: u8 = 0xE1;
const KIND_NODE_FORWARD: u8 = 0xE2;
const KIND_NODE_FORWARDED: u8 = 0xE3;

/// A request one node sends to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeRequest {
    /// Identify the sender and confirm liveness.
    Ping {
        /// The node sending the probe.
        from: NodeId,
    },
    /// Forward an opaque payload (a higher layer's encoded message) and wait for
    /// the peer's reply payload.
    Forward {
        /// The encoded message to hand to the peer.
        payload: Vec<u8>,
    },
}

/// A peer's answer to a [`NodeRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeReply {
    /// Reply to [`NodeRequest::Ping`]: the responder's identity.
    Pong {
        /// The node that answered.
        node: NodeId,
    },
    /// Reply to [`NodeRequest::Forward`]: the peer's result payload.
    Forwarded {
        /// The peer's encoded result.
        payload: Vec<u8>,
    },
}

/// A node-transport error: socket/IO, framing, or a protocol mismatch.
#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    /// Underlying socket/IO failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A framing or protocol failure (bad CRC, bad version, malformed body).
    #[error("protocol: {0}")]
    Protocol(#[from] ProtocolError),
    /// The peer closed the connection before it replied.
    #[error("peer closed the connection")]
    Closed,
    /// The peer sent a message kind that does not belong on this side (e.g. a
    /// reply where a request was expected).
    #[error("unexpected node message kind: {0:#x}")]
    UnexpectedKind(u8),
}

/// Convenience result for node-transport calls.
pub type Result<T> = std::result::Result<T, NodeError>;

/// A node request handler: given a peer request, produce the reply. Shared
/// across the listener's per-peer threads, so it must be `Send + Sync`.
pub type NodeHandler = Arc<dyn Fn(NodeRequest) -> NodeReply + Send + Sync>;

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Encoded a node id as a uvarint (the same integer encoding the wire uses).
fn write_node_id(buf: &mut Vec<u8>, node: NodeId) {
    write_uvarint(buf, node.get());
}

/// Read a node id written by [`write_node_id`].
fn read_node_id(buf: &[u8], pos: &mut usize) -> Result<NodeId> {
    read_uvarint(buf, pos)
        .map(NodeId::new)
        .map_err(|_| NodeError::Protocol(ProtocolError::Malformed { what: "node id" }))
}

/// The message kind of a decoded frame body (`body = version || kind || args`).
fn kind_of(body: &[u8]) -> Result<u8> {
    body.get(1)
        .copied()
        .ok_or(NodeError::Protocol(ProtocolError::Malformed {
            what: "node frame",
        }))
}

/// Encode a [`NodeRequest`] into a framed buffer ready to write to a socket.
fn encode_node_request(request: &NodeRequest) -> Vec<u8> {
    let (kind, args) = match request {
        NodeRequest::Ping { from } => {
            let mut args = Vec::new();
            write_node_id(&mut args, *from);
            (KIND_NODE_PING, args)
        }
        NodeRequest::Forward { payload } => {
            let mut args = Vec::new();
            protocol::write_bytes(&mut args, payload);
            (KIND_NODE_FORWARD, args)
        }
    };
    protocol::frame(protocol::encode_body(kind, args))
}

/// Encode a [`NodeReply`] into a framed buffer ready to write to a socket.
fn encode_node_reply(reply: &NodeReply) -> Vec<u8> {
    let (kind, args) = match reply {
        NodeReply::Pong { node } => {
            let mut args = Vec::new();
            write_node_id(&mut args, *node);
            (KIND_NODE_PONG, args)
        }
        NodeReply::Forwarded { payload } => {
            let mut args = Vec::new();
            protocol::write_bytes(&mut args, payload);
            (KIND_NODE_FORWARDED, args)
        }
    };
    protocol::frame(protocol::encode_body(kind, args))
}

/// Decode a request body (version + kind + args), already CRC-checked.
fn decode_node_request(body: &[u8]) -> Result<NodeRequest> {
    let mut pos = 2; // skip version + kind
    match kind_of(body)? {
        KIND_NODE_PING => Ok(NodeRequest::Ping {
            from: read_node_id(body, &mut pos)?,
        }),
        KIND_NODE_FORWARD => Ok(NodeRequest::Forward {
            payload: protocol::read_bytes_field(body, &mut pos)?,
        }),
        other => Err(NodeError::UnexpectedKind(other)),
    }
}

/// Decode a reply body (version + kind + args), already CRC-checked.
fn decode_node_reply(body: &[u8]) -> Result<NodeReply> {
    let mut pos = 2; // skip version + kind
    match kind_of(body)? {
        KIND_NODE_PONG => Ok(NodeReply::Pong {
            node: read_node_id(body, &mut pos)?,
        }),
        KIND_NODE_FORWARDED => Ok(NodeReply::Forwarded {
            payload: protocol::read_bytes_field(body, &mut pos)?,
        }),
        other => Err(NodeError::UnexpectedKind(other)),
    }
}

// ---------------------------------------------------------------------------
// Listener (server side)
// ---------------------------------------------------------------------------

/// A node's listening endpoint: accepts peer connections and serves each on its
/// own thread by calling the configured [`NodeHandler`].
pub struct NodeListener {
    listener: TcpListener,
    node: NodeId,
    handler: NodeHandler,
}

impl NodeListener {
    /// Bind `addr`, advertise identity `node`, and serve requests with `handler`.
    pub fn bind(node: NodeId, addr: SocketAddr, handler: NodeHandler) -> Result<Self> {
        let listener = TcpListener::bind(addr)?;
        Ok(NodeListener {
            listener,
            node,
            handler,
        })
    }

    /// The address the listener is bound to (useful before `serve`, and in tests
    /// with port 0).
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The node identity this listener advertises.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Accept and serve peer connections until the process ends. Each peer gets a
    /// dedicated thread; the peer set is the cluster membership (bounded).
    pub fn serve(self) -> Result<()> {
        let NodeListener {
            listener,
            node,
            handler,
        } = self;
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let handler = Arc::clone(&handler);
                    thread::Builder::new()
                        .name(format!("redunt-node-peer-{}", node.get()))
                        .spawn(move || serve_peer(stream, node, handler))?;
                }
                Err(err) => warn!(node = node.get(), error = %err, "node accept error"),
            }
        }
        Ok(())
    }
}

/// Serve one peer connection: read a request, call the handler, write the reply,
/// until the peer closes or sends a frame we cannot parse.
fn serve_peer(mut stream: TcpStream, node: NodeId, handler: NodeHandler) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    debug!(node = node.get(), peer = %peer, "peer connected");
    loop {
        let body = match protocol::read_body_or_eof(&mut stream) {
            Ok(Some(body)) => body,
            Ok(None) => break, // clean close between frames
            Err(err) => {
                warn!(node = node.get(), peer = %peer, error = %err, "node frame error");
                break;
            }
        };
        let reply = match decode_node_request(&body) {
            Ok(request) => handler(request),
            Err(err) => {
                warn!(node = node.get(), peer = %peer, error = %err, "malformed node request");
                break;
            }
        };
        if protocol::write_frame(&mut stream, &encode_node_reply(&reply)).is_err() {
            break;
        }
    }
    debug!(node = node.get(), peer = %peer, "peer disconnected");
}

// ---------------------------------------------------------------------------
// Client (caller side)
// ---------------------------------------------------------------------------

/// A synchronous client to a peer node over one reused connection.
pub struct NodeClient {
    from: NodeId,
    stream: TcpStream,
}

impl NodeClient {
    /// Connect to the peer at `addr`, identifying this end as `from`.
    pub fn connect(from: NodeId, addr: SocketAddr) -> Result<Self> {
        let stream = TcpStream::connect(addr)?;
        Ok(NodeClient { from, stream })
    }

    /// Send `request` and block for the peer's reply.
    pub fn call(&mut self, request: &NodeRequest) -> Result<NodeReply> {
        protocol::write_frame(&mut self.stream, &encode_node_request(request))?;
        match protocol::read_body_or_eof(&mut self.stream)? {
            Some(body) => decode_node_reply(&body),
            None => Err(NodeError::Closed),
        }
    }

    /// Liveness check: returns the peer's node id.
    pub fn ping(&mut self) -> Result<NodeId> {
        match self.call(&NodeRequest::Ping { from: self.from })? {
            NodeReply::Pong { node } => Ok(node),
            NodeReply::Forwarded { .. } => Err(NodeError::UnexpectedKind(KIND_NODE_FORWARDED)),
        }
    }

    /// Forward an opaque payload and return the peer's reply payload.
    pub fn forward(&mut self, payload: Vec<u8>) -> Result<Vec<u8>> {
        match self.call(&NodeRequest::Forward { payload })? {
            NodeReply::Forwarded { payload } => Ok(payload),
            NodeReply::Pong { .. } => Err(NodeError::UnexpectedKind(KIND_NODE_PONG)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Start a listener on an ephemeral port with `handler`, returning its
    /// address and the node id it advertises.
    fn spawn_listener(handler: NodeHandler) -> SocketAddr {
        let listener = NodeListener::bind(NodeId::new(2), "127.0.0.1:0".parse().unwrap(), handler)
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let _ = listener.serve();
        });
        addr
    }

    fn echoing_handler() -> NodeHandler {
        Arc::new(|request: NodeRequest| match request {
            NodeRequest::Ping { .. } => NodeReply::Pong {
                node: NodeId::new(2),
            },
            NodeRequest::Forward { payload } => {
                let mut out = payload;
                out.reverse();
                NodeReply::Forwarded { payload: out }
            }
        })
    }

    #[test]
    fn two_nodes_exchange_ping_and_forwarded_payloads_over_one_connection() {
        let addr = spawn_listener(echoing_handler());
        let mut client = NodeClient::connect(NodeId::new(1), addr).unwrap();

        assert_eq!(client.ping().unwrap(), NodeId::new(2));
        assert_eq!(
            client.forward(b"hello".to_vec()).unwrap(),
            b"olleh".to_vec()
        );
        // The connection is reused for later calls.
        assert_eq!(client.ping().unwrap(), NodeId::new(2));
        assert_eq!(client.forward(Vec::new()).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn request_and_reply_frames_round_trip() {
        for request in [
            NodeRequest::Ping {
                from: NodeId::new(7),
            },
            NodeRequest::Forward {
                payload: vec![1, 2, 3, 255],
            },
        ] {
            let framed = encode_node_request(&request);
            let body = body_of(&framed);
            assert_eq!(decode_node_request(body).unwrap(), request);
        }

        for reply in [
            NodeReply::Pong {
                node: NodeId::new(9),
            },
            NodeReply::Forwarded {
                payload: vec![9, 8, 7],
            },
        ] {
            let framed = encode_node_reply(&reply);
            let body = body_of(&framed);
            assert_eq!(decode_node_reply(body).unwrap(), reply);
        }
    }

    #[test]
    fn a_reply_frame_is_not_a_valid_request_and_vice_versa() {
        let reply_frame = encode_node_reply(&NodeReply::Pong {
            node: NodeId::new(1),
        });
        let reply_body = body_of(&reply_frame);
        assert!(matches!(
            decode_node_request(reply_body),
            Err(NodeError::UnexpectedKind(KIND_NODE_PONG))
        ));

        let request_frame = encode_node_request(&NodeRequest::Forward { payload: vec![0] });
        let request_body = body_of(&request_frame);
        assert!(matches!(
            decode_node_reply(request_body),
            Err(NodeError::UnexpectedKind(KIND_NODE_FORWARD))
        ));
    }

    /// Strip the 8-byte frame header (`len || crc`) to get the body.
    fn body_of(frame: &[u8]) -> &[u8] {
        &frame[8..]
    }
}
