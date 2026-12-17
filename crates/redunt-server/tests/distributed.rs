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
//! Between every pair of nodes the harness interposes a **controllable relay**: a
//! transparent byte pipe that can be *cut* to emulate a real network partition.
//! It is not a mock of the system under test — while enabled it forwards every
//! byte unchanged, and a cut genuinely severs the link (live connections are shut
//! down and new ones refused), exactly as a partition would.
//!
//! Sub-phase **P1.6a** covers the harness itself and its first scenarios: a
//! cluster boots and serves, per-table requests route across the nodes (so
//! forwarding really happens), and a crashed node restarts with its committed
//! rows intact.
//!
//! Sub-phase **P1.6b** adds cluster-scale fault injection: a **network partition**
//! (no node ever serves a stale second copy of a table it does not own, and the
//! cluster reconverges when the link heals), a **split cluster** (each table is
//! served by exactly one side — no split-brain), a **rolling restart** of every
//! node, and the loss of a **majority of nodes** — each with **no committed-data
//! loss**.
//!
//! Sub-phase **P1.6e** adds a **cluster-wide backup/restore**: every node's data
//! directory is captured into a real per-node archive (the `redunt-ops` backup
//! container), and the whole cluster is recovered from those archives into fresh
//! directories — every committed row intact.
//!
//! Sub-phase **P1.6f** adds **scale/load validation**: a five-node cluster serves
//! a concurrent, multi-connection workload — several writer threads create tables
//! and insert rows through different gateways while reader threads continuously
//! re-read the rows already committed — and every acknowledged write stays durable
//! and reachable through every node for the whole run, with placement spread
//! across the larger member set.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_ops::backup::{backup_dir, restore_dir};
use redunt_server::protocol::{read_response, write_request, Request, Response};

/// Cargo-provided path to the just-built multi-node child binary.
const NODE_BIN: &str = env!("CARGO_BIN_EXE_cluster_node");

/// Shards per node — a small fixed number keeps each node's on-disk footprint
/// tiny while still exercising real shard routing inside every node.
const SHARDS: usize = 4;

/// How long to wait after cutting or healing a link before asserting, so the
/// relays have settled (existing connections severed / reconnections made). The
/// relay severs live connections synchronously on a cut, so this only needs to
/// cover the kernel round-trip.
const SETTLE: Duration = Duration::from_millis(200);

/// The heavy distributed scenarios each boot several real processes, so they run
/// one at a time: this keeps port allocation and CPU use bounded and the run
/// deterministic.
static SERIAL: Mutex<()> = Mutex::new(());

/// Serialize a heavy scenario for the duration of its test.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A committed row: its table, record id, and the integer value stored in it.
type Row = (String, RecordId, i64);

// ---------------------------------------------------------------------------
// Controllable network relay (a real partition emulator)
// ---------------------------------------------------------------------------

/// Per-read poll interval of a relay pipe: a pipe wakes this often to notice a
/// cut, so a cut severs an idle connection promptly.
const PIPE_POLL: Duration = Duration::from_millis(50);

/// A transparent, cuttable TCP relay from one node to another. While enabled it
/// copies bytes unchanged; a [`Relay::cut`] shuts down the live connections and
/// refuses new ones, modelling a network partition rather than a crash (the
/// processes stay up).
struct Relay {
    /// The address peers dial to reach the far side through this relay.
    addr: SocketAddr,
    /// Whether the link currently passes traffic.
    enabled: Arc<AtomicBool>,
    /// Set when the relay is dropped to stop its accept loop.
    stop: Arc<AtomicBool>,
    /// Relay-side sockets of live connections, so a cut severs them at once.
    live: Arc<Mutex<Vec<TcpStream>>>,
    acceptor: Option<thread::JoinHandle<()>>,
}

impl Relay {
    /// Start a relay whose far side is the node transport at `target`.
    fn start(target: SocketAddr) -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").expect("relay bind");
        let addr = listener.local_addr().expect("relay addr");
        listener
            .set_nonblocking(true)
            .expect("relay nonblocking accept");

        let enabled = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let live: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));

        let acceptor = {
            let enabled = Arc::clone(&enabled);
            let stop = Arc::clone(&stop);
            let live = Arc::clone(&live);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) if enabled.load(Ordering::SeqCst) => {
                            let enabled = Arc::clone(&enabled);
                            let live = Arc::clone(&live);
                            thread::spawn(move || forward(stream, target, enabled, live));
                        }
                        Ok((stream, _)) => {
                            // Cut: refuse the connection outright.
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Relay {
            addr,
            enabled,
            stop,
            live,
            acceptor: Some(acceptor),
        }
    }

    /// Sever the link: refuse new connections and shut down the live ones.
    fn cut(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        for stream in self.live.lock().unwrap_or_else(|p| p.into_inner()).iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// Restore the link.
    fn heal(&self) {
        self.enabled.store(true, Ordering::SeqCst);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.acceptor.take() {
            let _ = handle.join();
        }
    }
}

/// Pipe one accepted connection to the far side, tracking the client-facing
/// socket so a cut can sever it.
fn forward(
    client: TcpStream,
    target: SocketAddr,
    enabled: Arc<AtomicBool>,
    live: Arc<Mutex<Vec<TcpStream>>>,
) {
    // The far node may be momentarily down (e.g. mid-restart): drop the
    // connection so the caller reconnects on its next call.
    let upstream = match TcpStream::connect(target) {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let _ = client.set_read_timeout(Some(PIPE_POLL));
    let _ = upstream.set_read_timeout(Some(PIPE_POLL));
    if let Ok(tracked) = client.try_clone() {
        live.lock().unwrap_or_else(|p| p.into_inner()).push(tracked);
    }

    let (client_rx, upstream_tx) = match (client.try_clone(), upstream.try_clone()) {
        (Ok(client_rx), Ok(upstream_tx)) => (client_rx, upstream_tx),
        _ => return,
    };
    let reverse_enabled = Arc::clone(&enabled);
    let up = thread::spawn(move || pipe(client, upstream_tx, reverse_enabled)); // client -> upstream
    pipe(upstream, client_rx, enabled); // upstream -> client
    let _ = up.join();
}

/// Copy bytes from `src` to `dst` until either side closes or the link is cut.
fn pipe(mut src: TcpStream, mut dst: TcpStream, enabled: Arc<AtomicBool>) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        if !enabled.load(Ordering::SeqCst) {
            break;
        }
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if dst.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(err)
                if err.kind() == ErrorKind::WouldBlock || err.kind() == ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    let _ = src.shutdown(Shutdown::Both);
    let _ = dst.shutdown(Shutdown::Both);
}

/// The full mesh of inter-node relays. Every node reaches each peer through the
/// relay for that directed link, so a test can cut any set of links.
struct Network {
    relays: BTreeMap<(u64, u64), Relay>,
}

impl Network {
    /// Build one relay per directed link `(from, to)` fronting `to`'s transport.
    fn start(ids: &[u64], binds: &[SocketAddr]) -> Network {
        let index = |id: u64| ids.iter().position(|&x| x == id).expect("member");
        let mut relays = BTreeMap::new();
        for &from in ids {
            for &to in ids {
                if from != to {
                    relays.insert((from, to), Relay::start(binds[index(to)]));
                }
            }
        }
        Network { relays }
    }

    /// The relay address a `from` node dials to reach peer `to`.
    fn addr(&self, from: u64, to: u64) -> SocketAddr {
        self.relays
            .get(&(from, to))
            .expect("directed link exists")
            .addr
    }

    /// Cut every link that crosses the partition described by `side`: a link is
    /// severed exactly when its two endpoints are on opposite sides. With
    /// `|id| id == n` this isolates `n`; with any two-sided split it severs the
    /// boundary while leaving each side internally connected.
    fn cut_where(&self, side: impl Fn(u64) -> bool) {
        for ((from, to), relay) in &self.relays {
            if side(*from) != side(*to) {
                relay.cut();
            }
        }
    }

    /// Restore every link.
    fn heal_all(&self) {
        for relay in self.relays.values() {
            relay.heal();
        }
    }
}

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

/// Read one row through `client`.
fn get(client: &mut TcpStream, table: &str, id: RecordId) -> Response {
    call(
        client,
        &Request::Get {
            table: table.to_string(),
            id,
        },
    )
}

/// Read one row and assert it holds `value`.
fn expect_row(client: &mut TcpStream, table: &str, id: RecordId, value: i64, ctx: &str) {
    match get(client, table, id) {
        Response::Record(Some(record)) => assert_eq!(
            record.fields,
            vec![(ColumnId(2), Value::Int(value))],
            "{ctx}"
        ),
        other => panic!("{ctx}: expected a record, got {other:?}"),
    }
}

/// Read one row and assert it is unavailable (a typed error) — never a stale
/// second copy.
fn expect_gone(client: &mut TcpStream, table: &str, id: RecordId, ctx: &str) {
    match get(client, table, id) {
        Response::Error { .. } => {}
        other => panic!("{ctx}: expected an unavailable error, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// One real node process
// ---------------------------------------------------------------------------

/// A single real node process, plus everything needed to crash and restart it.
struct Node {
    /// Stable node id (its identity in the cluster).
    id: u64,
    /// The fixed node-transport address this node binds (peers reach it through
    /// the per-link relays pointing here).
    node_bind: SocketAddr,
    /// The relay addresses this node dials for its peers.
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

    /// Start the node again on a **replacement** data directory (used to recover
    /// a node from a restored backup); the previous directory is dropped.
    fn restart_on_dir(&mut self, dir: tempfile::TempDir) {
        let (child, wire) = spawn_process(self.id, self.node_bind, dir.path(), &self.peers);
        self.dir = dir;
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
/// other as a peer (through the per-link relays), so all of them agree on the
/// same membership and routing map.
struct Cluster {
    nodes: Vec<Node>,
    network: Network,
}

impl Cluster {
    /// Boot one process per id; each gets the others as peers.
    fn start(ids: &[u64]) -> Cluster {
        let binds: Vec<SocketAddr> = ids.iter().map(|_| free_addr()).collect();
        let network = Network::start(ids, &binds);
        let mut nodes = Vec::new();
        for (i, &id) in ids.iter().enumerate() {
            let peers: Vec<(u64, SocketAddr)> = ids
                .iter()
                .filter(|&&peer| peer != id)
                .map(|&peer| (peer, network.addr(id, peer)))
                .collect();
            nodes.push(Node::spawn(id, binds[i], peers));
        }
        Cluster { nodes, network }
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

    /// Cut every link crossing the given partition (see [`Network::cut_where`]).
    fn cut_where(&self, side: impl Fn(u64) -> bool) {
        self.network.cut_where(side);
    }

    /// Restore every inter-node link.
    fn heal_all(&self) {
        self.network.heal_all();
    }

    /// Crash every node (used to stop the cluster before a cluster-wide backup).
    fn crash_all(&mut self) {
        for node in &mut self.nodes {
            node.crash();
        }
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

/// Create `tables` tables through `gateway` (so placement is decided by the
/// cluster), insert one integer value per table, and return the committed rows.
fn seed(cluster: &Cluster, gateway: u64, tables: u32, base: i64) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut client = cluster.node(gateway).client();
    for i in 0..tables {
        let name = format!("t{i}");
        match call(&mut client, &Request::CreateTable { name: name.clone() }) {
            Response::TableCreated { .. } => {}
            other => panic!("expected TableCreated for {name}, got {other:?}"),
        }
        let value = base + i as i64;
        let rid = match call(
            &mut client,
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
    rows
}

/// Map every table to its single owning node, read from the live host sets.
fn owners(cluster: &Cluster) -> BTreeMap<String, u64> {
    let mut map = BTreeMap::new();
    for id in cluster.ids() {
        for name in hosted(cluster.node(id)) {
            map.insert(name, id);
        }
    }
    map
}

/// The first seeded row owned by `id`.
fn row_owned_by<'a>(rows: &'a [Row], owners: &BTreeMap<String, u64>, id: u64) -> &'a Row {
    rows.iter()
        .find(|(name, _, _)| owners[name] == id)
        .unwrap_or_else(|| panic!("node {id} owns no seeded row"))
}

/// The seeded rows a given node owns.
fn rows_owned_by(rows: &[Row], owners: &BTreeMap<String, u64>, id: u64) -> Vec<Row> {
    rows.iter()
        .filter(|(name, _, _)| owners[name] == id)
        .cloned()
        .collect()
}

/// Read every row through every node.
fn read_all_everywhere(cluster: &Cluster, rows: &[Row], ctx: &str) {
    for via in cluster.ids() {
        let mut client = cluster.node(via).client();
        for (name, rid, value) in rows {
            expect_row(&mut client, name, *rid, *value, ctx);
        }
    }
}

// ---------------------------------------------------------------------------
// Scenarios — P1.6a
// ---------------------------------------------------------------------------

/// A three-node cluster boots, listens on both transports, and serves requests.
#[test]
fn three_real_nodes_boot_listen_and_serve() {
    let _guard = serial();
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
    let _guard = serial();
    let cluster = Cluster::start(&[1, 2, 3]);
    let ids = cluster.ids();

    const TABLES: u32 = 96;
    let rows = seed(&cluster, 1, TABLES, 1000);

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

    read_all_everywhere(&cluster, &rows, "a committed row via every node");
}

/// A node that is killed and restarted on the same address over the same data
/// directory recovers every committed row. While it is down its partitions are
/// unavailable (the survivors route to it and fail) — never served from a stale
/// second copy, because ownership is exclusive and fenced.
#[test]
fn a_crashed_node_restarts_with_its_committed_rows_intact() {
    let _guard = serial();
    let mut cluster = Cluster::start(&[1, 2, 3]);
    let ids = cluster.ids();

    const TABLES: u32 = 48;
    let rows = seed(&cluster, 1, TABLES, 5000);
    let owner = owners(&cluster);
    assert_eq!(owner.len(), TABLES as usize);

    // The victim is the owner of the first table; the witness is any other node.
    let victim = owner[&rows[0].0];
    let witness = *ids.iter().find(|&&id| id != victim).expect("a peer exists");
    let victim_tables: BTreeSet<String> = owner
        .iter()
        .filter(|(_, id)| **id == victim)
        .map(|(name, _)| name.clone())
        .collect();
    assert!(
        !victim_tables.is_empty(),
        "the victim must own at least one table"
    );
    let owned = rows_owned_by(&rows, &owner, victim);
    let (probe, probe_id, probe_value) = owned[0].clone();

    // Crash the victim: its partitions are now unavailable through any survivor.
    cluster.node_mut(victim).crash();
    {
        let mut client = cluster.node(witness).client();
        expect_gone(
            &mut client,
            &probe,
            probe_id,
            "a crashed owner's table through a survivor",
        );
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
            expect_row(
                &mut client,
                name,
                *rid,
                *value,
                "a committed row must survive the crash",
            );
        }
    }

    // A survivor can reach the partition again (its link to the victim reconnected).
    {
        let mut client = cluster.node(witness).client();
        expect_row(
            &mut client,
            &probe,
            probe_id,
            probe_value,
            "a survivor reaching the victim after its restart",
        );
    }
}

// ---------------------------------------------------------------------------
// Scenarios — P1.6b (cluster-scale fault injection)
// ---------------------------------------------------------------------------

/// A network partition (a live but unreachable node) never yields a stale second
/// copy: a partitioned owner's tables are unavailable everywhere, each side can
/// only serve what it owns, and the cluster reconverges when the link heals.
#[test]
fn a_network_partition_serves_no_stale_copy_and_heals() {
    let _guard = serial();
    let cluster = Cluster::start(&[1, 2, 3]);
    let rows = seed(&cluster, 1, 96, 1000);
    let owner = owners(&cluster);

    // A victim (the owner of the first row) and a survivor that owns other rows.
    let victim = owner[&rows[0].0];
    let survivor = *cluster
        .ids()
        .iter()
        .find(|&&id| id != victim)
        .expect("a peer exists");
    let (victim_table, victim_id, victim_value) = rows[0].clone();
    let (survivor_table, survivor_id, survivor_value) =
        row_owned_by(&rows, &owner, survivor).clone();

    // Isolate the victim: every link it touches is severed, while the other two
    // stay connected to each other.
    cluster.cut_where(|id| id == victim);
    thread::sleep(SETTLE);

    // Through a survivor the victim's data is unavailable — never a stale copy…
    {
        let mut client = cluster.node(survivor).client();
        expect_gone(
            &mut client,
            &victim_table,
            victim_id,
            "the partitioned owner's table through a survivor",
        );
        // …but the survivor still serves what it owns.
        expect_row(
            &mut client,
            &survivor_table,
            survivor_id,
            survivor_value,
            "a survivor-owned table through that survivor",
        );
    }
    // The victim still serves its own data locally — the process is up, only the
    // network is cut — yet cannot reach a peer, so a peer's data is gone there too.
    {
        let mut client = cluster.node(victim).client();
        expect_row(
            &mut client,
            &victim_table,
            victim_id,
            victim_value,
            "an owned table through the partitioned owner itself",
        );
        expect_gone(
            &mut client,
            &survivor_table,
            survivor_id,
            "a peer-owned table through the partitioned owner",
        );
    }

    // Heal the partition; the link reconnects and the data is served again.
    cluster.heal_all();
    thread::sleep(SETTLE);
    {
        let mut client = cluster.node(survivor).client();
        expect_row(
            &mut client,
            &victim_table,
            victim_id,
            victim_value,
            "the owner's table through a survivor after healing",
        );
    }
}

/// A cluster split into two isolated sides never double-serves a table: each
/// table is served by exactly the side that owns it and by no other, and when the
/// split heals the whole cluster reconverges.
#[test]
fn a_split_cluster_never_double_serves_a_table() {
    let _guard = serial();
    let cluster = Cluster::start(&[1, 2, 3]);
    let rows = seed(&cluster, 1, 96, 2000);
    let owner = owners(&cluster);

    // Split {1} | {2,3}: only the boundary links (1-2, 1-3) are severed.
    cluster.cut_where(|id| id == 1);
    thread::sleep(SETTLE);

    let mut side_one = cluster.node(1).client();
    let mut side_rest = cluster.node(2).client();
    for (name, rid, value) in &rows {
        if owner[name] == 1 {
            // Owned by node 1: node 1 serves it; the other side must not.
            expect_row(
                &mut side_one,
                name,
                *rid,
                *value,
                "a row owned by node 1 on its own side",
            );
            expect_gone(
                &mut side_rest,
                name,
                *rid,
                "a row owned by node 1 on the other side",
            );
        } else {
            // Owned by a peer: the {2,3} side serves it (locally or forwarded
            // across the intact 2-3 link); node 1 must not.
            expect_row(
                &mut side_rest,
                name,
                *rid,
                *value,
                "a peer-owned row on the {2,3} side",
            );
            expect_gone(
                &mut side_one,
                name,
                *rid,
                "a peer-owned row on node 1's side",
            );
        }
    }

    // Heal: every row reads back through every node.
    cluster.heal_all();
    thread::sleep(SETTLE);
    read_all_everywhere(&cluster, &rows, "a row through every node after healing");
}

/// Restarting every node in turn (a rolling restart) loses no committed data and
/// leaves placement unchanged; each node's partitions are unavailable only while
/// it is actually down.
#[test]
fn a_rolling_restart_preserves_every_committed_row() {
    let _guard = serial();
    let mut cluster = Cluster::start(&[1, 2, 3]);
    let rows = seed(&cluster, 1, 48, 3000);
    let owner = owners(&cluster);

    for &id in &cluster.ids() {
        let tables: BTreeSet<String> = owner
            .iter()
            .filter(|(_, owner_id)| **owner_id == id)
            .map(|(name, _)| name.clone())
            .collect();
        assert!(!tables.is_empty(), "node {id} owns at least one table");
        let owned = rows_owned_by(&rows, &owner, id);
        let (probe, probe_id, probe_value) = owned[0].clone();
        let survivor = *cluster
            .ids()
            .iter()
            .find(|&&peer| peer != id)
            .expect("a peer exists");

        // Down: its tables are unavailable through a survivor.
        cluster.node_mut(id).crash();
        {
            let mut client = cluster.node(survivor).client();
            expect_gone(
                &mut client,
                &probe,
                probe_id,
                "a crashed node's table through a survivor",
            );
        }

        // Up again: same placement, same rows, reachable from a survivor.
        cluster.node_mut(id).restart();
        assert_eq!(
            hosted(cluster.node(id)),
            tables,
            "a rolling restart keeps node {id}'s placement"
        );
        {
            let mut client = cluster.node(id).client();
            for (name, rid, value) in &owned {
                expect_row(
                    &mut client,
                    name,
                    *rid,
                    *value,
                    "a committed row across a rolling restart",
                );
            }
        }
        {
            let mut client = cluster.node(survivor).client();
            expect_row(
                &mut client,
                &probe,
                probe_id,
                probe_value,
                "a survivor reaching a node after its rolling restart",
            );
        }
    }

    read_all_everywhere(
        &cluster,
        &rows,
        "a row through every node after the rolling restart",
    );
}

/// The loss of a majority of nodes (two of three) reveals no stale copy and loses
/// no committed data once the lost nodes restart: the lone survivor serves only
/// its own tables in the meantime, and every row is intact afterwards.
#[test]
fn losing_a_majority_of_nodes_loses_no_committed_data() {
    let _guard = serial();
    let mut cluster = Cluster::start(&[1, 2, 3]);
    let rows = seed(&cluster, 1, 48, 4000);
    let owner = owners(&cluster);

    let survivor = 1u64;
    let victims = [2u64, 3u64];
    let (own_table, own_id, own_value) = row_owned_by(&rows, &owner, survivor).clone();

    for &victim in &victims {
        cluster.node_mut(victim).crash();
    }

    // The lone survivor serves its own data but cannot conjure a lost node's
    // copy: its link to each lost node fails until that node returns.
    {
        let mut client = cluster.node(survivor).client();
        expect_row(
            &mut client,
            &own_table,
            own_id,
            own_value,
            "the survivor's own row after a majority loss",
        );
        for &victim in &victims {
            let (name, rid, _) = row_owned_by(&rows, &owner, victim).clone();
            expect_gone(
                &mut client,
                &name,
                rid,
                "a lost node's row after a majority loss",
            );
        }
    }

    // Bring the majority back: no committed data was lost.
    for &victim in &victims {
        cluster.node_mut(victim).restart();
    }
    read_all_everywhere(
        &cluster,
        &rows,
        "a row through every node after recovering a majority loss",
    );
}

// ---------------------------------------------------------------------------
// Scenarios — P1.6e (cluster-wide backup / restore)
// ---------------------------------------------------------------------------

/// A **cluster-wide backup** captures every node's data directory, and the whole
/// cluster is recovered from those archives into fresh directories: every
/// committed row survives the round trip, and each node hosts exactly the tables
/// it hosted before.
#[test]
fn a_cluster_wide_backup_restores_every_committed_row() {
    let _guard = serial();
    let mut cluster = Cluster::start(&[1, 2, 3]);
    let ids = cluster.ids();
    let rows = seed(&cluster, 1, 48, 6000);
    let owner = owners(&cluster);

    // The placement every node is expected to host after recovery.
    let expected: BTreeMap<u64, BTreeSet<String>> = ids
        .iter()
        .map(|&id| {
            let hosted = owner
                .iter()
                .filter(|(_, owner_id)| **owner_id == id)
                .map(|(name, _)| name.clone())
                .collect();
            (id, hosted)
        })
        .collect();

    // Cluster-wide backup: stop every node, then archive its data directory.
    cluster.crash_all();
    let root = tempfile::TempDir::new().expect("backup root");
    let mut archives: Vec<(u64, PathBuf)> = Vec::new();
    for &id in &ids {
        let archive = root.path().join(format!("node{id}.redunt"));
        let stats = backup_dir(cluster.node(id).dir.path(), &archive).expect("backup a node");
        assert!(stats.files > 0, "node {id} has durable files to back up");
        archives.push((id, archive));
    }

    // Disaster recovery: restore each archive into a fresh data directory and
    // bring the node back up on it.
    for (id, archive) in &archives {
        let fresh = tempfile::TempDir::new().expect("fresh data dir");
        let stats = restore_dir(archive, fresh.path()).expect("restore a node");
        assert!(stats.files > 0, "restore recovered files");
        cluster.node_mut(*id).restart_on_dir(fresh);
    }

    // Each node hosts exactly the tables it did before, and every row is readable
    // through every node from the restored data.
    for &id in &ids {
        assert_eq!(
            hosted(cluster.node(id)),
            expected[&id],
            "node {id} placement after restore"
        );
    }
    read_all_everywhere(
        &cluster,
        &rows,
        "a committed row after a cluster-wide restore",
    );
}

// ---------------------------------------------------------------------------
// Scenarios — P1.6f (scale / load validation)
// ---------------------------------------------------------------------------

/// **Scale and load validation.** A five-node cluster serves a concurrent,
/// multi-connection workload: several writer threads create tables and insert
/// rows through different gateways while reader threads continuously re-read the
/// rows already committed. Every acknowledged write stays durable and reachable
/// through every node for the whole run, and placement spreads the workload
/// across the larger member set.
#[test]
fn a_five_node_cluster_serves_a_concurrent_load_without_losing_a_committed_row() {
    let _guard = serial();
    let cluster = Cluster::start(&[1, 2, 3, 4, 5]);
    let ids = cluster.ids();

    // Four writers through four distinct gateways, each owning a disjoint table
    // range; two readers that never stop re-checking what is already committed.
    const WRITERS: usize = 4;
    const PER_WRITER: u32 = 24;
    const TOTAL: u32 = WRITERS as u32 * PER_WRITER;

    let committed: Arc<Mutex<Vec<Row>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));

    // Reader threads: while the writers run, repeatedly read back every row
    // committed so far through a gateway and assert it still serves the exact
    // value. A committed row must never become unreadable while the cluster is up.
    let mut readers = Vec::new();
    for r in 0..2usize {
        let mut client = cluster.node(ids[r % ids.len()]).client();
        let committed = Arc::clone(&committed);
        let stop = Arc::clone(&stop);
        readers.push(thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let snapshot = committed.lock().unwrap_or_else(|p| p.into_inner()).clone();
                for (name, rid, value) in &snapshot {
                    expect_row(
                        &mut client,
                        name,
                        *rid,
                        *value,
                        "a committed row re-read under concurrent load",
                    );
                }
                // Yield briefly so the readers never hot-spin while the writers
                // are still populating the first tables.
                thread::sleep(Duration::from_millis(1));
            }
        }));
    }

    // Writer threads: each drives its own client through a distinct gateway,
    // creating a disjoint table range and inserting one row into each table.
    let mut writers = Vec::new();
    for w in 0..WRITERS {
        let mut client = cluster.node(ids[w % ids.len()]).client();
        let committed = Arc::clone(&committed);
        writers.push(thread::spawn(move || {
            for i in 0..PER_WRITER {
                let name = format!("w{w}_t{i}");
                match call(&mut client, &Request::CreateTable { name: name.clone() }) {
                    Response::TableCreated { .. } => {}
                    other => panic!("expected TableCreated for {name}, got {other:?}"),
                }
                let value = (w as i64) * 1000 + i as i64;
                let rid = match call(
                    &mut client,
                    &Request::Insert {
                        table: name.clone(),
                        records: vec![vec![(ColumnId(2), Value::Int(value))]],
                    },
                ) {
                    Response::Inserted(mut inserted) => inserted.remove(0),
                    other => panic!("expected Inserted for {name}, got {other:?}"),
                };
                committed
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((name, rid, value));
            }
        }));
    }

    for handle in writers {
        handle.join().expect("a writer thread panicked");
    }
    stop.store(true, Ordering::SeqCst);
    for handle in readers {
        handle.join().expect("a reader thread panicked");
    }

    let rows = committed.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert_eq!(
        rows.len(),
        TOTAL as usize,
        "every writer committed every one of its rows"
    );

    // Placement covers every table exactly once and spreads across the cluster,
    // so the load really fanned out over the larger member set.
    let owner = owners(&cluster);
    assert_eq!(
        owner.len(),
        TOTAL as usize,
        "every table is hosted exactly once"
    );
    let hosting = ids
        .iter()
        .filter(|id| owner.values().any(|o| o == *id))
        .count();
    assert!(
        hosting >= 3,
        "the workload spreads across the cluster, not one or two nodes (hosts: {hosting})"
    );

    // Every acknowledged row is durable and reachable through every node.
    read_all_everywhere(&cluster, &rows, "a committed row after a concurrent load");
}
