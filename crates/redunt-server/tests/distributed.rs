//! A real multi-node distributed-correctness harness (P1.6).
//!
//! Everything here boots **real `redunt-server` processes** through the test-only
//! `cluster_node` binary — each with its own client wire listener and its own
//! node-to-node transport — and drives them through the client wire protocol over
//! loopback TCP. There are **no mocks**: routing, forwarding, durability and
//! crash recovery all happen across process and socket boundaries, so an
//! in-process shortcut cannot hide a defect.
//!
//! The harness owns each child process so a test can `SIGKILL` one and restart it
//! on the same address over the same data directory, which is how the fault
//! scenarios below inject a genuine node crash. The `cluster_node` binary prints
//! a single `LISTENING <addr>` line once both ports are live, so the harness
//! learns each node's ephemeral wire port before it connects.
//!
//! Sub-phase P1.6a covers the harness itself and its first scenarios: a cluster
//! boots and serves, per-table requests route across the nodes (so forwarding
//! really happens), and a crashed node restarts with its committed rows intact.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_server::protocol::{read_response, write_request, Request, Response};

/// Cargo-provided path to the just-built multi-node child binary.
const NODE_BIN: &str = env!("CARGO_BIN_EXE_cluster_node");

/// Shards per node — a small fixed number keeps each node's on-disk footprint
/// tiny while still exercising real shard routing inside every node.
const SHARDS: usize = 4;

// ---------------------------------------------------------------------------
// Wire client helpers
// ---------------------------------------------------------------------------

/// Reserve a free loopback port by binding and immediately dropping a listener.
fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    listener.local_addr().expect("reserved addr")
}

/// Open a client connection to a node's wire endpoint.
fn connect(wire: SocketAddr) -> TcpStream {
    TcpStream::connect(wire).expect("connect to node")
}

/// Send one request over `stream` and return the next response.
fn call(stream: &mut TcpStream, req: &Request) -> Response {
    write_request(stream, req).expect("write request");
    read_response(stream)
        .expect("read response")
        .expect("a response frame")
}

// ---------------------------------------------------------------------------
// One real node process
// ---------------------------------------------------------------------------

/// A single real node process, plus everything needed to crash and restart it.
struct Node {
    /// Stable node id (its identity in the cluster).
    id: u64,
    /// The fixed node-transport address peers reach this node on.
    node_bind: SocketAddr,
    /// The peers this node forwards to (`id@addr`).
    peers: Vec<(u64, SocketAddr)>,
    /// The node's data directory, kept alive for the whole test (dropped — and so
    /// removed — only when the node handle is). Reused across a restart so the
    /// restarted process recovers the same durable state.
    dir: tempfile::TempDir,
    /// The node's current wire listener address (re-read on each restart, since
    /// the wire port is ephemeral).
    wire: SocketAddr,
    /// The live child process.
    child: Child,
}

impl Node {
    /// Spawn a node on `node_bind` with a fresh data directory, waiting until both
    /// listeners are live.
    fn spawn(id: u64, node_bind: SocketAddr, peers: Vec<(u64, SocketAddr)>) -> Node {
        let dir = tempfile::TempDir::new().expect("node data dir");
        let (child, wire) = spawn_process(id, node_bind, dir.path(), &peers);
        Node {
            id,
            node_bind,
            peers,
            dir,
            wire,
            child,
        }
    }

    /// Terminate the process abruptly (`SIGKILL` on Unix) and reap it — a real
    /// crash with no graceful shutdown or WAL flush.
    fn crash(&mut self) {
        self.child.kill().expect("kill node");
        self.child.wait().expect("reap node");
    }

    /// Start the node again on its configured address, recovering the same data
    /// directory the crashed process left behind.
    fn restart(&mut self) {
        let (child, wire) = spawn_process(self.id, self.node_bind, self.dir.path(), &self.peers);
        self.child = child;
        self.wire = wire;
    }

    /// A fresh client connection to this node's current wire endpoint.
    fn client(&self) -> TcpStream {
        connect(self.wire)
    }
}

/// Spawn the `cluster_node` child and read the wire address it reports. Retries
/// briefly: a restart reuses the node-transport port a just-killed process held,
/// and the kernel may need a moment to release it.
fn spawn_process(
    id: u64,
    node_bind: SocketAddr,
    dir: &Path,
    peers: &[(u64, SocketAddr)],
) -> (Child, SocketAddr) {
    let mut last = String::new();
    for _ in 0..40 {
        match try_spawn(id, node_bind, dir, peers) {
            Ok(pair) => return pair,
            Err(err) => {
                last = err;
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    panic!("node {id} on {node_bind} failed to start: {last}");
}

/// One spawn attempt: succeed only once the child has reported a bound wire port.
fn try_spawn(
    id: u64,
    node_bind: SocketAddr,
    dir: &Path,
    peers: &[(u64, SocketAddr)],
) -> Result<(Child, SocketAddr), String> {
    let mut cmd = Command::new(NODE_BIN);
    cmd.arg(id.to_string())
        .arg("127.0.0.1:0")
        .arg(node_bind.to_string())
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (peer_id, addr) in peers {
        cmd.arg(format!("{peer_id}@{addr}"));
    }
    let mut child = cmd.spawn().map_err(|err| err.to_string())?;
    match read_listening(&mut child) {
        Some(wire) => Ok((child, wire)),
        None => {
            let status = child
                .wait()
                .map(|s| s.to_string())
                .unwrap_or_else(|_| "unknown".into());
            let mut stderr = String::new();
            if let Some(mut handle) = child.stderr.take() {
                let _ = handle.read_to_string(&mut stderr);
            }
            Err(format!("exited ({status}): {}", stderr.trim()))
        }
    }
}

/// Read the child's `LISTENING <addr>` handshake line, or `None` if it exited
/// without one.
fn read_listening(child: &mut Child) -> Option<SocketAddr> {
    let stdout = child.stdout.take()?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    line.trim().strip_prefix("LISTENING ")?.parse().ok()
}

// ---------------------------------------------------------------------------
// The cluster
// ---------------------------------------------------------------------------

/// A set of real node processes configured as one cluster: every node knows every
/// other as a peer, so all of them agree on the same membership and routing map.
struct Cluster {
    nodes: Vec<Node>,
}

impl Cluster {
    /// Boot one process per id; each gets the others as peers.
    fn start(ids: &[u64]) -> Cluster {
        let binds: Vec<SocketAddr> = ids.iter().map(|_| free_addr()).collect();
        let mut nodes = Vec::new();
        for (i, &id) in ids.iter().enumerate() {
            let peers: Vec<(u64, SocketAddr)> = ids
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(j, &peer_id)| (peer_id, binds[j]))
                .collect();
            nodes.push(Node::spawn(id, binds[i], peers));
        }
        Cluster { nodes }
    }

    /// The configured node ids.
    fn ids(&self) -> Vec<u64> {
        self.nodes.iter().map(|n| n.id).collect()
    }

    /// A node by id.
    fn node(&self, id: u64) -> &Node {
        self.nodes
            .iter()
            .find(|n| n.id == id)
            .expect("node is a member")
    }

    /// A node by id, mutably (to crash or restart it).
    fn node_mut(&mut self, id: u64) -> &mut Node {
        self.nodes
            .iter_mut()
            .find(|n| n.id == id)
            .expect("node is a member")
    }
}

/// The tables a node physically hosts — its own `ListTables` view (runtime-wide,
/// never forwarded), so this is the node's real on-disk placement.
fn hosted(node: &Node) -> BTreeSet<String> {
    let mut client = node.client();
    match call(&mut client, &Request::ListTables) {
        Response::Tables(names) => names.into_iter().collect(),
        other => panic!("expected Tables, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

/// A three-node cluster boots, listens on both transports, and serves requests.
#[test]
fn three_real_nodes_boot_listen_and_serve() {
    let cluster = Cluster::start(&[1, 2, 3]);
    for node in &cluster.nodes {
        let mut client = node.client();
        assert_eq!(call(&mut client, &Request::Ping), Response::Pong);
        match call(&mut client, &Request::Health) {
            Response::Health(h) => assert_eq!(h.shards, SHARDS),
            other => panic!("expected Health, got {other:?}"),
        }
        // Each node owns no tables yet.
        match call(&mut client, &Request::ListTables) {
            Response::Tables(names) => assert!(names.is_empty()),
            other => panic!("expected Tables, got {other:?}"),
        }
    }
}

/// Tables created through one node are placed across all three real nodes, and
/// every row is readable back through every node — locally where the node owns
/// the table, and by forwarding across the node transport where it does not.
#[test]
fn per_table_requests_route_across_nodes_and_read_back_everywhere() {
    let cluster = Cluster::start(&[1, 2, 3]);
    let ids = cluster.ids();

    const TABLES: u32 = 96;
    let mut rows: Vec<(String, RecordId, i64)> = Vec::new();
    {
        let mut gateway = cluster.node(1).client();
        for i in 0..TABLES {
            let name = format!("t{i}");
            match call(&mut gateway, &Request::CreateTable { name: name.clone() }) {
                Response::TableCreated { .. } => {}
                other => panic!("expected TableCreated for {name}, got {other:?}"),
            }
            let value = 1000 + i as i64;
            let rid = match call(
                &mut gateway,
                &Request::Insert {
                    table: name.clone(),
                    records: vec![vec![(ColumnId(2), Value::Int(value))]],
                },
            ) {
                Response::Inserted(mut inserted) => inserted.remove(0),
                other => panic!("expected Inserted for {name}, got {other:?}"),
            };
            rows.push((name, rid, value));
        }
    }

    // Routing placed each table on exactly one of the three nodes: the host sets
    // are pairwise disjoint and cover every table.
    let mut union: BTreeSet<String> = BTreeSet::new();
    let mut hosts: Vec<(u64, BTreeSet<String>)> = Vec::new();
    for &id in &ids {
        let names = hosted(cluster.node(id));
        union.extend(names.iter().cloned());
        hosts.push((id, names));
    }
    assert_eq!(union.len(), TABLES as usize, "every table is hosted once");
    for (i, (id_a, a)) in hosts.iter().enumerate() {
        for (id_b, b) in hosts.iter().skip(i + 1) {
            assert!(
                a.is_disjoint(b),
                "nodes {id_a} and {id_b} must not both host a table"
            );
        }
    }
    // Node 1 does not own everything, so requests really were forwarded to peers.
    let node1_hosts = hosts
        .iter()
        .find(|(id, _)| *id == 1)
        .map(|(_, h)| h.len())
        .unwrap();
    assert!(
        node1_hosts < TABLES as usize,
        "with three nodes some tables must live on a peer (forwarding happened)"
    );

    // Every row reads back through every node.
    for &id in &ids {
        let mut reader = cluster.node(id).client();
        for (name, rid, value) in &rows {
            match call(
                &mut reader,
                &Request::Get {
                    table: name.clone(),
                    id: *rid,
                },
            ) {
                Response::Record(Some(r)) => {
                    assert_eq!(r.fields, vec![(ColumnId(2), Value::Int(*value))]);
                }
                other => panic!("node {id}: expected record for {name}, got {other:?}"),
            }
        }
    }
}

/// A node that is killed and restarted on the same address over the same data
/// directory recovers every committed row. While it is down its partitions are
/// unavailable (the survivors route to it and fail) — never served from a stale
/// second copy, because ownership is exclusive and fenced.
#[test]
fn a_crashed_node_restarts_with_its_committed_rows_intact() {
    let mut cluster = Cluster::start(&[1, 2, 3]);
    let ids = cluster.ids();

    const TABLES: u32 = 48;
    let mut rows: Vec<(String, RecordId, i64)> = Vec::new();
    {
        let mut gateway = cluster.node(1).client();
        for i in 0..TABLES {
            let name = format!("t{i}");
            let _ = call(&mut gateway, &Request::CreateTable { name: name.clone() });
            let value = 5000 + i as i64;
            let rid = match call(
                &mut gateway,
                &Request::Insert {
                    table: name.clone(),
                    records: vec![vec![(ColumnId(2), Value::Int(value))]],
                },
            ) {
                Response::Inserted(mut inserted) => inserted.remove(0),
                other => panic!("expected Inserted for {name}, got {other:?}"),
            };
            rows.push((name, rid, value));
        }
    }

    // Map every table to its single owning node from the live host sets.
    let mut owner: Vec<(String, u64)> = Vec::new();
    for &id in &ids {
        for name in hosted(cluster.node(id)) {
            owner.push((name, id));
        }
    }
    assert_eq!(owner.len(), TABLES as usize);
    let owner_of = |table: &str| -> Option<u64> {
        owner
            .iter()
            .find(|(name, _)| name == table)
            .map(|(_, id)| *id)
    };

    // The victim is the owner of the first table; the witness is any other node.
    let victim = owner_of(&rows[0].0).expect("first table has an owner");
    let witness = *ids.iter().find(|&&id| id != victim).expect("a peer exists");

    let victim_tables: BTreeSet<String> = owner
        .iter()
        .filter(|(_, id)| *id == victim)
        .map(|(name, _)| name.clone())
        .collect();
    assert!(
        !victim_tables.is_empty(),
        "the victim must own at least one table"
    );
    let owned: Vec<(String, RecordId, i64)> = rows
        .iter()
        .filter(|(name, _, _)| victim_tables.contains(name))
        .cloned()
        .collect();
    let probe = owned[0].clone();

    // Crash the victim: its partitions are now unavailable through any survivor.
    cluster.node_mut(victim).crash();
    {
        let mut client = cluster.node(witness).client();
        match call(
            &mut client,
            &Request::Get {
                table: probe.0.clone(),
                id: probe.1,
            },
        ) {
            Response::Error { .. } => {}
            other => panic!(
                "a crashed owner's table must be unavailable through node {witness}, got {other:?}"
            ),
        }
    }

    // Restart on the same address over the same data directory, then verify both
    // placement and data survived the crash.
    cluster.node_mut(victim).restart();
    assert_eq!(
        hosted(cluster.node(victim)),
        victim_tables,
        "the restarted node hosts exactly the tables it did before the crash"
    );
    {
        let mut client = cluster.node(victim).client();
        for (name, rid, value) in &owned {
            match call(
                &mut client,
                &Request::Get {
                    table: name.clone(),
                    id: *rid,
                },
            ) {
                Response::Record(Some(r)) => {
                    assert_eq!(
                        r.fields,
                        vec![(ColumnId(2), Value::Int(*value))],
                        "committed row {name} must survive the crash"
                    );
                }
                other => panic!(
                    "victim {victim}: expected record for {name} after restart, got {other:?}"
                ),
            }
        }
    }

    // A survivor can reach the partition again (its link to the victim reconnected).
    {
        let mut client = cluster.node(witness).client();
        match call(
            &mut client,
            &Request::Get {
                table: probe.0.clone(),
                id: probe.1,
            },
        ) {
            Response::Record(Some(r)) => {
                assert_eq!(r.fields, vec![(ColumnId(2), Value::Int(probe.2))]);
            }
            other => panic!("expected record via node {witness} after restart, got {other:?}"),
        }
    }
}
