//! The single-node shard-per-core runtime (WS6/M6), extended with VP-based
//! cross-node routing (WS7/P1.5b).
//!
//! Composed exactly as ADR-008 prescribes — **shard-per-core, shared-nothing**:
//!
//! - One fixed set of shard threads. Each shard owns its storage engine and the
//!   transaction managers of the tables routed to it; no shard touches another
//!   shard's state.
//! - A request for a table is routed to its owner shard (a pure function of the
//!   table name) and answered synchronously. Storage operations are never handed
//!   to an async runtime: the only threads are the shard workers and the bounded
//!   connection pool (P1.4e). Backpressure between a client and a shard is a
//!   bounded channel, not an unbounded queue.
//! - Ping/Health/table-listing are answered by the runtime itself (they span all
//!   shards); every per-table request is routed.
//!
//! ## Cross-node routing (P1.5b)
//!
//! A per-table request's table is a **partition key**: [`crate::cluster::Cluster`]
//! maps it to a virtual partition and then to its owner node. When the owner is
//! this node the request is served on the local shard fast path; when it is a peer
//! the request is forwarded over the node transport ([`crate::node`]) and the
//! peer's reply is returned unchanged. A single-node process (the default) has no
//! peers, so every request stays local and the behaviour is unchanged.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use redunt_partition::NodeId;
use redunt_tx::RecoveryReport;
use tracing::{debug, info, warn};

use crate::auth::AuthConfig;
use crate::cluster::{decode_forwarded_request, Cluster};
use crate::config::ServerConfig;
use crate::node::{NodeHandler, NodeListener, NodeReply, NodeRequest};
use crate::observability::Observability;
use crate::pool::ConnectionPool;
use crate::protocol::{
    encode_response, read_request, write_response, ErrorCode, HealthInfo, Request, Response,
    WireLag, WireProjection,
};
use crate::shard::{accumulate_recovery, shard_for, Shard};

/// One unit of work sent to a shard thread, with the channel it must reply on.
type Job = (Request, SyncSender<Response>);

/// The shard workers: the shared-nothing execution core (ADR-008). Held behind an
/// `Arc` so both the client request path and the node-transport handler can submit
/// work to the same shards.
struct Shards {
    /// One bounded inbox per shard; a full inbox blocks the producer (ADR-008).
    senders: Vec<SyncSender<Job>>,
    /// The number of shards (used to route a table to its owner).
    count: usize,
}

impl Shards {
    /// Open every shard and spawn its worker thread.
    fn open(config: &ServerConfig) -> Result<(Self, RecoveryReport), Box<dyn std::error::Error>> {
        let mut senders = Vec::with_capacity(config.shards);
        let mut recovery = RecoveryReport::default();
        for index in 0..config.shards {
            let mut shard = Shard::open(&config.data_dir, index, config.limits)?;
            // Capture what WAL replay actually did before the shard is moved to
            // its worker thread, so the process's recovery metrics are real.
            let shard_recovery = shard.recovery();
            accumulate_recovery(&mut recovery, &shard_recovery);
            debug!(
                shard = index,
                committed_txs = shard_recovery.committed_txs,
                discarded_txs = shard_recovery.discarded_txs,
                records_replayed = shard_recovery.replayed_records,
                wal_bytes_replayed = shard_recovery.wal_bytes_replayed,
                frames_replayed = shard_recovery.frames_replayed,
                checkpoint_lsn = shard_recovery.checkpoint_lsn,
                truncated_bytes = shard_recovery.truncated_bytes,
                "shard opened; WAL replayed"
            );
            let (tx, rx) = sync_channel::<Job>(config.queue_depth);
            thread::Builder::new()
                .name(format!("redunt-shard-{index}"))
                .spawn(move || {
                    // The shard executes requests one at a time on this thread.
                    while let Ok((req, reply)) = rx.recv() {
                        let resp = shard.handle(req);
                        // A dropped reply just means the client hung up; the
                        // shard keeps serving its other clients.
                        let _ = reply.send(resp);
                    }
                })?;
            senders.push(tx);
        }
        Ok((
            Shards {
                senders,
                count: config.shards,
            },
            recovery,
        ))
    }

    /// The number of shards.
    fn count(&self) -> usize {
        self.count
    }

    /// Send `req` to shard `index` and block for its reply.
    fn send(&self, index: usize, req: Request) -> Response {
        let (tx, rx) = sync_channel::<Response>(1);
        if self.senders[index].send((req, tx)).is_err() {
            return Response::Error {
                code: ErrorCode::Internal as u16,
                message: "shard thread has stopped".into(),
            };
        }
        rx.recv().unwrap_or(Response::Error {
            code: ErrorCode::Internal as u16,
            message: "shard dropped the reply".into(),
        })
    }

    /// Route a per-table request to the shard that owns its table and execute it.
    ///
    /// This is the **local** execution path: used for a request whose partition
    /// owner is this node, and by the node-transport handler to execute a
    /// forwarded request (so a forward never re-routes and can never loop).
    fn execute(&self, req: Request) -> Response {
        match route_table(&req) {
            Some(name) => self.send(shard_for(name, self.count), req),
            None => Response::Error {
                code: ErrorCode::BadRequest as u16,
                message: "request has no target table".into(),
            },
        }
    }
}

/// The runtime: a fixed set of shards, this node's cluster view, and the
/// process-wide operational state.
struct Runtime {
    /// The shard workers (shared with the node-transport handler).
    shards: Arc<Shards>,
    /// This node's routing view: VP-based owner lookup + peer forwarding.
    cluster: Cluster,
    /// The data directory (used for the readiness writability check).
    data_dir: PathBuf,
    /// Process metrics + health (WS10/M10).
    observability: Observability,
    /// Wire-authentication policy (P1.4c); enforced per connection.
    auth: AuthConfig,
    /// Process start, for uptime reporting.
    start: Instant,
}

impl Runtime {
    /// Open every shard, initialise cluster routing, and (when configured) start
    /// the node transport. Returns a shared runtime so the node-transport handler
    /// can reference the same shards.
    fn boot(config: &ServerConfig) -> Result<Arc<Self>, Box<dyn std::error::Error>> {
        let recovery_start = Instant::now();
        info!(
            shards = config.shards,
            queue_depth = config.queue_depth,
            data_dir = %config.data_dir.display(),
            "opening shards"
        );
        let (shards, recovery) = Shards::open(config)?;
        let observability = Observability::new(config.shards, &recovery, recovery_start.elapsed());
        info!(
            shards = config.shards,
            elapsed_ms = recovery_start.elapsed().as_millis() as u64,
            committed_txs = recovery.committed_txs,
            discarded_txs = recovery.discarded_txs,
            records_replayed = recovery.replayed_records,
            wal_bytes_replayed = recovery.wal_bytes_replayed,
            frames_replayed = recovery.frames_replayed,
            checkpoint_lsn = recovery.checkpoint_lsn,
            "recovery complete; runtime ready"
        );

        let cluster = Cluster::new(&config.cluster)?;
        info!(
            node_id = config.cluster.node_id.get(),
            peers = cluster.peer_count(),
            "cluster routing initialised"
        );

        let runtime = Arc::new(Runtime {
            shards: Arc::new(shards),
            cluster,
            data_dir: config.data_dir.clone(),
            observability,
            auth: config.auth.clone(),
            start: Instant::now(),
        });

        // Start the node transport only when configured. A single-node process
        // (the default) never listens and never forwards.
        if let Some(addr) = config.cluster.node_bind {
            let handler = node_handler(config.cluster.node_id, Arc::clone(&runtime.shards));
            let listener = NodeListener::bind(config.cluster.node_id, addr, handler)?;
            let bound = listener.local_addr()?;
            thread::Builder::new()
                .name(format!("redunt-node-{}", config.cluster.node_id.get()))
                .spawn(move || {
                    if let Err(err) = listener.serve() {
                        warn!(error = %err, "node listener stopped");
                    }
                })?;
            info!(
                node_id = config.cluster.node_id.get(),
                addr = %bound,
                "node transport listening"
            );
        }

        Ok(runtime)
    }

    /// Answer one request. Runtime-wide and operational requests are served
    /// here; every per-table request is routed to its owner shard.
    fn dispatch(&self, req: Request) -> Response {
        let started = Instant::now();
        // Publish the current uptime so a Metrics scrape reflects this instant.
        self.observability.set_uptime(self.start.elapsed());
        let (resp, is_write, is_error) = match req {
            Request::Ping => (Response::Pong, false, false),
            Request::Health => (Response::Health(self.health()), false, false),
            // Authentication frames are consumed during the connection handshake
            // (see `authenticate`). Reaching them here means the connection is
            // already authenticated — or this server does not require auth — so
            // acknowledge idempotently rather than misrouting them as table ops.
            Request::AuthStart | Request::Authenticate { .. } => (Response::AuthOk, false, false),
            Request::ListTables => (Response::Tables(self.list_tables()), false, false),
            Request::Ready => (Response::Ready(self.readiness()), false, false),
            Request::Metrics => (Response::Metrics(self.observability.render()), false, false),
            Request::Placement => (Response::Placement(self.placement()), false, false),
            // Projections span shards, so lag and listing are answered by asking
            // every shard for what it actually hosts, then aggregating.
            Request::ProjectionLag => {
                (Response::ProjectionLag(self.projection_lag()), false, false)
            }
            Request::ListProjections => {
                (Response::Projections(self.list_projections()), false, false)
            }
            // A drop carries no table to route on; broadcast so the owning shard
            // reclaims the projection.
            Request::DropProjection { name } => {
                let dropped = self.drop_projection(&name);
                (Response::ProjectionDropped { dropped }, true, false)
            }
            req => {
                let is_write = is_write(&req);
                let resp = self.route(req);
                let is_error = matches!(resp, Response::Error { .. });
                if is_write && !is_error {
                    self.observability.record_commit();
                    if let Response::Inserted(ids) = &resp {
                        self.observability.record_inserted(ids.len() as u64);
                    }
                }
                (resp, is_write, is_error)
            }
        };
        let elapsed = started.elapsed();
        self.observability
            .record_request(is_write, is_error, elapsed);
        debug!(
            write = is_write,
            error = is_error,
            latency_us = elapsed.as_micros() as u64,
            "request dispatched"
        );
        resp
    }

    /// Route a per-table request: to this node's own shards when this node owns
    /// the table's partition, or forwarded to the peer that owns it (P1.5b).
    fn route(&self, req: Request) -> Response {
        let name = match route_table(&req) {
            Some(name) => name,
            None => {
                return Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: "request has no target table".into(),
                };
            }
        };
        let owner = self.cluster.owner_of(name);
        if self.cluster.is_self(owner) {
            // Local fast path: execute on the owning shard.
            self.shards.execute(req)
        } else {
            // The peer executes this request locally and returns its reply.
            self.cluster.forward(owner, req)
        }
    }

    /// The union of every shard's table names (sorted, deduplicated).
    fn list_tables(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0..self.shards.count() {
            if let Response::Tables(mut shard_names) = self.shards.send(index, Request::ListTables)
            {
                names.append(&mut shard_names);
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// A runtime-wide health snapshot.
    fn health(&self) -> HealthInfo {
        HealthInfo {
            status: "ok".into(),
            shards: self.shards.count(),
            uptime_ms: self.start.elapsed().as_millis() as u64,
            commits: self.observability.commits(),
        }
    }

    /// Evaluate readiness from real checks: the process is ready only when it
    /// has shards and its data directory is writable. The check is performed
    /// now, not asserted.
    fn readiness(&self) -> bool {
        let (writable, detail) = self.data_dir_status();
        self.observability
            .readiness(self.shards.count(), writable, &detail)
            .is_ready()
    }

    /// Probe the data directory by writing and removing a small file.
    fn data_dir_status(&self) -> (bool, String) {
        let probe = self.data_dir.join(".redunt-readiness-probe");
        match std::fs::write(&probe, b"ok") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                (true, format!("{} writable", self.data_dir.display()))
            }
            Err(err) => (
                false,
                format!("{} not writable: {err}", self.data_dir.display()),
            ),
        }
    }

    /// The single-node table → shard placement, rendered for an operator. Every
    /// table name (across shards) is listed with the shard that owns it, so the
    /// output reflects the runtime's real routing, not an assumption.
    fn placement(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!("shards: {}\n", self.shards.count());
        let mut names = self.list_tables();
        names.sort();
        for name in names {
            let index = shard_for(&name, self.shards.count());
            let _ = writeln!(out, "table {name} -> shard {index}");
        }
        out
    }

    /// Every projection on every shard, aggregated into one view reflecting what
    /// each shard actually hosts.
    fn list_projections(&self) -> Vec<WireProjection> {
        let mut projections = Vec::new();
        for index in 0..self.shards.count() {
            if let Response::Projections(mut hosted) =
                self.shards.send(index, Request::ListProjections)
            {
                projections.append(&mut hosted);
            }
        }
        projections.sort_by_key(|p| p.id);
        projections.dedup_by_key(|p| p.id);
        projections
    }

    /// Projection lag derived from every shard's real projection state.
    fn projection_lag(&self) -> Vec<WireLag> {
        self.list_projections()
            .into_iter()
            .map(|p| WireLag {
                name: p.name,
                last_applied_source_commit: p.last_applied_source_commit,
                pending_changes: p.pending_changes,
                failed_update_count: p.failed_update_count,
                last_successful_sync_micros: p.last_successful_sync_micros,
            })
            .collect()
    }

    /// Drop `name` from whichever shard hosts it, reporting whether it existed.
    fn drop_projection(&self, name: &str) -> bool {
        let mut dropped = false;
        for index in 0..self.shards.count() {
            if let Response::ProjectionDropped { dropped: d } = self.shards.send(
                index,
                Request::DropProjection {
                    name: name.to_string(),
                },
            ) {
                dropped |= d;
            }
        }
        dropped
    }
}

/// The table a request targets, if any (`None` for runtime-wide requests).
fn route_table(req: &Request) -> Option<&str> {
    match req {
        Request::CreateTable { name } => Some(name),
        Request::Insert { table, .. }
        | Request::Get { table, .. }
        | Request::Update { table, .. }
        | Request::Delete { table, .. }
        | Request::Query { table, .. }
        | Request::CreateIndex { table, .. }
        | Request::DropIndex { table, .. }
        | Request::ListIndexes { table }
        | Request::CreateProjection { table, .. } => Some(table),
        Request::Ping
        | Request::Health
        | Request::ListTables
        | Request::Ready
        | Request::Metrics
        | Request::Placement
        | Request::ProjectionLag
        | Request::ListProjections
        | Request::DropProjection { .. }
        | Request::AuthStart
        | Request::Authenticate { .. } => None,
    }
}

/// Whether a request mutates state (used for the health commit counter).
fn is_write(req: &Request) -> bool {
    matches!(
        req,
        Request::CreateTable { .. }
            | Request::Insert { .. }
            | Request::Update { .. }
            | Request::Delete { .. }
            | Request::CreateIndex { .. }
            | Request::DropIndex { .. }
            | Request::CreateProjection { .. }
            | Request::DropProjection { .. }
    )
}

/// The node-transport request handler: answers pings and executes forwarded
/// requests **locally** on this node's shards.
///
/// A forwarded request is decoded from the wire and run through
/// [`Shards::execute`], which routes by table to the local owner shard. It is
/// deliberately not re-routed through [`Runtime::route`]: a forward targets the
/// node the sender already selected, so executing locally keeps forwarding
/// loop-free (a request hops at most once). A malformed payload yields a typed
/// error reply, never a panic.
fn node_handler(node: NodeId, shards: Arc<Shards>) -> NodeHandler {
    Arc::new(move |request| match request {
        NodeRequest::Ping { .. } => NodeReply::Pong { node },
        NodeRequest::Forward { payload } => {
            let response = match decode_forwarded_request(&payload) {
                Ok(req) => shards.execute(req),
                Err(err) => Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: format!("malformed forwarded request: {err}"),
                },
            };
            NodeReply::Forwarded {
                payload: encode_response(&response),
            }
        }
    })
}

/// Perform the challenge-response handshake when the runtime requires
/// authentication (P1.4c). Returns `true` if the connection may proceed to serve
/// requests; on `false` the caller closes the connection (an error frame has
/// already been written where possible).
///
/// Generic over the transport so the handshake runs unchanged over a plain
/// `TcpStream` or an encrypted TLS stream (P1.4d).
fn authenticate<S: Read + Write>(stream: &mut S, auth: &AuthConfig, peer: &str) -> bool {
    if !auth.is_required() {
        return true;
    }
    // The client opens the handshake; anything else is an unauthenticated request.
    if !matches!(read_request(stream), Ok(Some(Request::AuthStart))) {
        reject(stream, peer, "authentication required");
        return false;
    }
    let nonce = match auth.nonce() {
        Ok(nonce) => nonce,
        Err(err) => {
            warn!(peer, error = %err, "failed to generate an authentication nonce");
            let _ = write_response(
                stream,
                &Response::Error {
                    code: ErrorCode::Internal as u16,
                    message: "authentication unavailable".into(),
                },
            );
            return false;
        }
    };
    if write_response(
        stream,
        &Response::AuthChallenge {
            nonce: nonce.clone(),
        },
    )
    .is_err()
    {
        return false;
    }
    match read_request(stream) {
        Ok(Some(Request::Authenticate { user, proof })) => {
            if !auth.verify(&user, &nonce, &proof) {
                warn!(peer, user = %user, "authentication failed");
                reject(stream, peer, "invalid credentials");
                return false;
            }
            if write_response(stream, &Response::AuthOk).is_err() {
                return false;
            }
            debug!(peer, user = %user, "connection authenticated");
            true
        }
        _ => {
            warn!(peer, "malformed authentication response");
            reject(stream, peer, "invalid authentication response");
            false
        }
    }
}

/// Write an `Unauthorized` error frame for a rejected connection.
fn reject<S: Write>(stream: &mut S, peer: &str, message: &str) {
    warn!(peer, message, "connection rejected");
    let _ = write_response(
        stream,
        &Response::Error {
            code: ErrorCode::Unauthorized as u16,
            message: message.to_string(),
        },
    );
}

/// Serve one client connection: authenticate, then read frames, dispatch, write
/// replies, until the peer closes or a framing error ends the conversation.
///
/// Generic over the transport: the same conversation runs over a plain
/// `TcpStream` or an encrypted TLS stream (P1.4d); `peer` is captured by the
/// caller before any TLS wrapping.
fn serve_connection<S: Read + Write>(mut stream: S, peer: String, runtime: Arc<Runtime>) {
    debug!(peer = %peer, "client connected");
    if authenticate(&mut stream, &runtime.auth, &peer) {
        // A clean EOF, a truncated frame, or a failed write all end the conversation.
        while let Ok(Some(req)) = read_request(&mut stream) {
            let resp = runtime.dispatch(req);
            if write_response(&mut stream, &resp).is_err() {
                break;
            }
        }
    }
    debug!(peer = %peer, "client disconnected");
}

/// Serve one accepted socket, wrapping it in TLS when the server is configured
/// for it. The peer address is read from the socket before any wrapping so it is
/// still available for logging.
fn serve_socket(stream: TcpStream, tls: Option<Arc<rustls::ServerConfig>>, runtime: Arc<Runtime>) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    match tls {
        Some(config) => match rustls::ServerConnection::new(config) {
            Ok(conn) => serve_connection(rustls::StreamOwned::new(conn, stream), peer, runtime),
            Err(err) => warn!(peer = %peer, error = %err, "TLS setup failed"),
        },
        None => serve_connection(stream, peer, runtime),
    }
}

/// A bound single-node server: a runtime plus its listening socket, ready to
/// [`Server::run`]. Splitting "bind" from "run" lets a caller (or a test) learn
/// the actual address before the accept loop begins.
pub struct Server {
    listener: TcpListener,
    /// The bounded connection pool: accepted sockets are handed here rather than
    /// spawning one thread per connection (P1.4e). It owns the runtime and the
    /// resolved TLS configuration through its worker closure.
    pool: ConnectionPool<TcpStream>,
}

impl Server {
    /// Open every shard and bind the wire listener. Opens the data directory's
    /// shards first so a startup failure is reported before we advertise a port.
    pub fn bind(config: &ServerConfig) -> Result<Self, Box<dyn std::error::Error>> {
        // Resolve TLS before we advertise a port: a bad certificate or key
        // should fail startup loudly rather than accept connections in the clear.
        let tls = config.tls.server_config()?;
        let runtime = Runtime::boot(config)?;
        let metrics = runtime
            .observability
            .register_connection_pool(config.max_connections);
        let listener = TcpListener::bind(config.bind)?;
        // The pool borrows the runtime and the resolved TLS configuration; each
        // worker serves one connection at a time, as a dedicated thread used to.
        let worker_runtime = Arc::clone(&runtime);
        let pool = ConnectionPool::new(
            config.max_connections,
            config.connection_backlog,
            metrics,
            move |stream| serve_socket(stream, tls.clone(), Arc::clone(&worker_runtime)),
        );
        Ok(Server { listener, pool })
    }

    /// The address the wire listener is bound to.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Run the accept loop until the process is terminated. Accepted connections
    /// are handed to the bounded connection pool (P1.4e): at most
    /// `max_connections` are served at once and at most `connection_backlog`
    /// wait, so load cannot spawn unbounded threads. The wire loop stays
    /// synchronous; a storage operation is never deferred to an async task
    /// (ADR-008).
    pub fn run(self) -> std::io::Result<()> {
        let Server { listener, pool } = self;
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    if let Err(err) = pool.submit(stream) {
                        warn!(error = %err, "failed to hand connection to the pool");
                    }
                }
                Err(err) => warn!(error = %err, "accept error"),
            }
        }
        Ok(())
    }
}

/// Bind and serve a single-node database, blocking until the process ends.
pub fn serve(config: ServerConfig) -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::bind(&config)?;
    let addr = server.local_addr()?;
    info!(
        pid = std::process::id(),
        addr = %addr,
        wire_version = crate::protocol::WIRE_VERSION,
        shards = config.shards,
        data_dir = %config.data_dir.display(),
        tls = config.tls.is_enabled(),
        "ReduntDB single-node listening"
    );
    server.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CmpOp, WireCmp, WireSort};
    use redunt_core::schema::ColumnId;
    use redunt_core::{RecordId, Value};

    fn runtime(dir: &std::path::Path, shards: usize) -> Arc<Runtime> {
        let cfg = ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), shards, 8)
            .unwrap();
        Runtime::boot(&cfg).unwrap()
    }

    #[test]
    fn end_to_end_routing_and_queries() {
        let tmp = tempfile::TempDir::new().unwrap();
        let rt = runtime(tmp.path(), 4);

        assert_eq!(rt.dispatch(Request::Ping), Response::Pong);
        assert!(matches!(
            rt.dispatch(Request::CreateTable {
                name: "users".into()
            }),
            Response::TableCreated { .. }
        ));

        let inserted = rt.dispatch(Request::Insert {
            table: "users".into(),
            records: vec![
                vec![(ColumnId(2), Value::Int(30))],
                vec![(ColumnId(2), Value::Int(41))],
            ],
        });
        let ids = match inserted {
            Response::Inserted(ids) => ids,
            other => panic!("expected Inserted, got {other:?}"),
        };
        assert_eq!(ids.len(), 2);

        let got = rt.dispatch(Request::Get {
            table: "users".into(),
            id: ids[0],
        });
        match got {
            Response::Record(Some(r)) => {
                assert_eq!(r.fields, vec![(ColumnId(2), Value::Int(30))]);
            }
            other => panic!("expected record, got {other:?}"),
        }

        // A predicate + sort + limit over the wire.
        let page = rt.dispatch(Request::Query {
            table: "users".into(),
            predicate: vec![WireCmp {
                column: ColumnId(2),
                op: CmpOp::Gt,
                value: Some(Value::Int(35)),
            }],
            sort: vec![WireSort {
                column: ColumnId(2),
                ascending: true,
            }],
            limit: Some(10),
            cursor: None,
        });
        match page {
            Response::Page(p) => assert_eq!(p.rows.len(), 1),
            other => panic!("expected page, got {other:?}"),
        }

        match rt.dispatch(Request::Health) {
            Response::Health(h) => {
                assert_eq!(h.shards, 4);
                // CreateTable + Insert are the two mutating requests so far.
                assert_eq!(h.commits, 2);
            }
            other => panic!("expected health, got {other:?}"),
        }
    }

    #[test]
    fn list_tables_aggregates_across_shards() {
        let tmp = tempfile::TempDir::new().unwrap();
        let rt = runtime(tmp.path(), 4);
        for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            let _ = rt.dispatch(Request::CreateTable { name: name.into() });
        }
        match rt.dispatch(Request::ListTables) {
            Response::Tables(names) => assert_eq!(names.len(), 8),
            other => panic!("expected tables, got {other:?}"),
        }
    }

    #[test]
    fn operational_endpoints_reflect_real_state() {
        let tmp = tempfile::TempDir::new().unwrap();
        let rt = runtime(tmp.path(), 2);

        // Readiness is evaluated from a real data-dir probe → ready.
        assert_eq!(rt.dispatch(Request::Ready), Response::Ready(true));

        let _ = rt.dispatch(Request::CreateTable {
            name: "users".into(),
        });

        match rt.dispatch(Request::Placement) {
            Response::Placement(text) => {
                assert!(text.contains("shards: 2"));
                assert!(text.contains("table users -> shard"));
            }
            other => panic!("expected placement, got {other:?}"),
        }

        match rt.dispatch(Request::ProjectionLag) {
            Response::ProjectionLag(lags) => assert!(lags.is_empty()),
            other => panic!("expected projection lag, got {other:?}"),
        }

        match rt.dispatch(Request::Metrics) {
            Response::Metrics(text) => {
                assert!(text.contains("redunt_requests_total"));
                assert!(text.contains("redunt_shards 2"));
            }
            other => panic!("expected metrics, got {other:?}"),
        }
    }

    #[test]
    fn routing_and_write_helpers() {
        assert!(is_write(&Request::Insert {
            table: "t".into(),
            records: vec![]
        }));
        assert!(!is_write(&Request::Get {
            table: "t".into(),
            id: RecordId::new_v7()
        }));
        assert_eq!(
            route_table(&Request::CreateTable { name: "t".into() }),
            Some("t")
        );
        assert_eq!(route_table(&Request::Ping), None);
    }
}
