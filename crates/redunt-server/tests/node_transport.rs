//! Node-to-node transport over real loopback sockets (P1.5a).
//!
//! The in-module tests cover the frame round-trip and a single client; this
//! exercises the transport end to end on real sockets: several concurrent
//! clients, sustained reuse of one connection, and a payload large enough to
//! span many reads.

use std::net::SocketAddr;
use std::sync::Arc;
use std::thread;

use redunt_partition::NodeId;
use redunt_server::node::{NodeClient, NodeHandler, NodeListener, NodeReply, NodeRequest};

/// Start an echoing listener on an ephemeral port; return its address.
fn spawn_echo_listener() -> SocketAddr {
    let handler: NodeHandler = Arc::new(|request: NodeRequest| match request {
        NodeRequest::Ping { .. } => NodeReply::Pong {
            node: NodeId::new(42),
        },
        NodeRequest::Forward { payload } => {
            // Invert every byte so a correct reply is unambiguous.
            let out = payload.into_iter().map(|b| !b).collect();
            NodeReply::Forwarded { payload: out }
        }
    });
    let listener =
        NodeListener::bind(NodeId::new(42), "127.0.0.1:0".parse().unwrap(), handler).expect("bind");
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = listener.serve();
    });
    addr
}

#[test]
fn concurrent_clients_and_large_payloads_round_trip() {
    let addr = spawn_echo_listener();

    // Several clients, each reusing one connection for several calls.
    let mut handles = Vec::new();
    for client_id in 0..4u64 {
        handles.push(thread::spawn(move || {
            let mut client = NodeClient::connect(NodeId::new(client_id), addr).unwrap();
            assert_eq!(client.ping().unwrap(), NodeId::new(42));
            for round in 0..3u8 {
                let payload = vec![client_id as u8, round, 0xAA];
                let expected: Vec<u8> = payload.iter().map(|b| !b).collect();
                assert_eq!(client.forward(payload).unwrap(), expected);
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn a_payload_larger_than_one_socket_read_round_trips() {
    let addr = spawn_echo_listener();
    let mut client = NodeClient::connect(NodeId::new(1), addr).unwrap();

    // 200 KiB spans many TCP reads; the framing must reassemble it exactly.
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let expected: Vec<u8> = payload.iter().map(|b| !b).collect();
    assert_eq!(client.forward(payload).unwrap(), expected);
}
