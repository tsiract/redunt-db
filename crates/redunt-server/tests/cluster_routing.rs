//! Two-node VP-based routing over real loopback sockets (P1.5b).
//!
//! Boots two real servers, each with the other as its peer, and drives them
//! through the client wire protocol. A per-table request is routed by the table's
//! virtual partition: when the owner is the local node it is served on the shard
//! fast path, and when the owner is the peer it is forwarded over the node
//! transport and answered by the peer. This test asserts the full round trip for
//! both cases with no in-process shortcuts, and that the routing actually split
//! the tables across the two nodes (i.e. forwarding really happened).

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;

use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_partition::NodeId;
use redunt_server::config::{ClusterConfig, ServerConfig};
use redunt_server::protocol::{read_response, write_request, Request, Response};
use redunt_server::runtime::Server;

/// Reserve a free loopback port by binding and immediately dropping a listener.
fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    listener.local_addr().expect("reserved addr")
}

/// Boot a server configured for multi-node routing on an ephemeral wire port.
/// Returns its wire address; the accept loop runs detached.
fn boot(
    dir: &std::path::Path,
    node: u64,
    node_bind: SocketAddr,
    peer: (u64, SocketAddr),
) -> SocketAddr {
    let mut cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), 2, 8).unwrap();
    cfg.cluster = ClusterConfig {
        node_id: NodeId::new(node),
        node_bind: Some(node_bind),
        peers: vec![(NodeId::new(peer.0), peer.1)],
        replication_factor: 2,
    };
    let server = Server::bind(&cfg).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let _ = server.run();
    });
    addr
}

fn connect(addr: SocketAddr) -> TcpStream {
    TcpStream::connect(addr).expect("connect")
}

/// Send one request and return the next response.
fn call(stream: &mut TcpStream, req: &Request) -> Response {
    write_request(stream, req).unwrap();
    read_response(stream).unwrap().unwrap()
}

#[test]
fn a_request_for_a_peer_owned_table_is_forwarded_and_answered() {
    let dir1 = tempfile::TempDir::new().unwrap();
    let dir2 = tempfile::TempDir::new().unwrap();
    let node_bind1 = free_addr();
    let node_bind2 = free_addr();
    let wire1 = boot(dir1.path(), 1, node_bind1, (2, node_bind2));
    let wire2 = boot(dir2.path(), 2, node_bind2, (1, node_bind1));

    let mut c1 = connect(wire1);
    let mut c2 = connect(wire2);
    assert_eq!(call(&mut c2, &Request::Ping), Response::Pong);

    // Create and populate tables through node 2 only. Routing decides, per table,
    // whether node 2 serves it locally or forwards it to node 1.
    const TABLES: u32 = 64;
    for i in 0..TABLES {
        let name = format!("t{i}");
        match call(&mut c2, &Request::CreateTable { name: name.clone() }) {
            Response::TableCreated { .. } => {}
            other => panic!("expected table created for {name}, got {other:?}"),
        }
        let value = 1000 + i as i64;
        let ids = match call(
            &mut c2,
            &Request::Insert {
                table: name.clone(),
                records: vec![vec![(ColumnId(2), Value::Int(value))]],
            },
        ) {
            Response::Inserted(ids) => ids,
            other => panic!("expected inserted for {name}, got {other:?}"),
        };
        // Read it back through node 2 as well: a peer-owned table exercises the
        // full forward round trip, a self-owned table the local fast path.
        match call(
            &mut c2,
            &Request::Get {
                table: name.clone(),
                id: ids[0],
            },
        ) {
            Response::Record(Some(r)) => {
                assert_eq!(r.fields, vec![(ColumnId(2), Value::Int(value))]);
            }
            other => panic!("expected record for {name}, got {other:?}"),
        }
    }

    // Each node lists exactly the tables it physically hosts. The two sets are
    // disjoint and together cover every table; both are non-empty, so routing
    // really split the workload across the two nodes (forwarding happened).
    let hosted1 = local_tables(&mut c1);
    let hosted2 = local_tables(&mut c2);
    assert_eq!(hosted1.len() + hosted2.len(), TABLES as usize);
    assert!(
        hosted1.iter().all(|name| !hosted2.contains(name)),
        "the two nodes must not both host a table"
    );
    assert!(
        !hosted1.is_empty(),
        "node 1 must host some tables (requests were forwarded to it)"
    );
    assert!(
        !hosted2.is_empty(),
        "node 2 must host some tables (requests served locally)"
    );
}

/// The table names a node physically hosts (its `ListTables` view; it does not
/// forward this request).
fn local_tables(stream: &mut TcpStream) -> Vec<String> {
    match call(stream, &Request::ListTables) {
        Response::Tables(names) => names,
        other => panic!("expected tables, got {other:?}"),
    }
}
