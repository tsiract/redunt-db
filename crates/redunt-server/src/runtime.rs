//! The single-node shard-per-core runtime (WS6/M6).
//!
//! Composed exactly as ADR-008 prescribes — **shard-per-core, shared-nothing**:
//!
//! - One fixed set of shard threads. Each shard owns its storage engine and the
//!   transaction managers of the tables routed to it; no shard touches another
//!   shard's state.
//! - A request for a table is routed to its owner shard (a pure function of the
//!   table name) and answered synchronously. Storage operations are never handed
//!   to an async runtime: the only threads are the shard workers and one thread
//!   per client connection. Backpressure between a client and a shard is a
//!   bounded channel, not an unbounded queue.
//! - Ping/Health/table-listing are answered by the runtime itself (they span all
//!   shards); every per-table request is routed.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::config::ServerConfig;
use crate::protocol::{read_request, write_response, ErrorCode, HealthInfo, Request, Response};
use crate::shard::{shard_for, Shard};

/// One unit of work sent to a shard thread, with the channel it must reply on.
type Job = (Request, SyncSender<Response>);

/// The single-node runtime: a fixed set of shard threads plus process-wide state.
struct Runtime {
    /// One bounded inbox per shard; a full inbox blocks the producer (ADR-008).
    shards: Vec<SyncSender<Job>>,
    /// The number of shards (used to route a table to its owner).
    shard_count: usize,
    /// Committed mutating requests observed since start (health counter).
    commits: AtomicU64,
    /// Process start, for uptime reporting.
    start: Instant,
}

impl Runtime {
    /// Open every shard and spawn its worker thread.
    fn boot(config: &ServerConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let mut shards = Vec::with_capacity(config.shards);
        for index in 0..config.shards {
            let mut shard = Shard::open(&config.data_dir, index, config.limits)?;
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
            shards.push(tx);
        }
        Ok(Runtime {
            shards,
            shard_count: config.shards,
            commits: AtomicU64::new(0),
            start: Instant::now(),
        })
    }

    /// Answer one request. Runtime-wide requests are served here; every
    /// per-table request is routed to its owner shard.
    fn dispatch(&self, req: Request) -> Response {
        match req {
            Request::Ping => Response::Pong,
            Request::Health => Response::Health(self.health()),
            Request::ListTables => Response::Tables(self.list_tables()),
            req => {
                let is_write = is_write(&req);
                let resp = self.route(req);
                if is_write && !matches!(resp, Response::Error { .. }) {
                    self.commits.fetch_add(1, Ordering::Relaxed);
                }
                resp
            }
        }
    }

    /// Route a per-table request to the shard that owns its table.
    fn route(&self, req: Request) -> Response {
        let index = match route_table(&req) {
            Some(name) => shard_for(name, self.shard_count),
            None => {
                return Response::Error {
                    code: ErrorCode::BadRequest as u16,
                    message: "request has no target table".into(),
                };
            }
        };
        self.send_to_shard(index, req)
    }

    /// Send `req` to shard `index` and block for its reply.
    fn send_to_shard(&self, index: usize, req: Request) -> Response {
        let (tx, rx) = sync_channel::<Response>(1);
        if self.shards[index].send((req, tx)).is_err() {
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

    /// The union of every shard's table names (sorted, deduplicated).
    fn list_tables(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0..self.shards.len() {
            if let Response::Tables(mut shard_names) =
                self.send_to_shard(index, Request::ListTables)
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
            shards: self.shard_count,
            uptime_ms: self.start.elapsed().as_millis() as u64,
            commits: self.commits.load(Ordering::Relaxed),
        }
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
        | Request::Query { table, .. } => Some(table),
        Request::Ping | Request::Health | Request::ListTables => None,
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
    )
}

/// Serve one client connection: read frames, dispatch, write replies, until the
/// peer closes or a framing error ends the conversation.
fn serve_connection(mut stream: TcpStream, runtime: Arc<Runtime>) {
    // A clean EOF, a truncated frame, or a failed write all end the conversation.
    while let Ok(Some(req)) = read_request(&mut stream) {
        let resp = runtime.dispatch(req);
        if write_response(&mut stream, &resp).is_err() {
            break;
        }
    }
}

/// A bound single-node server: a runtime plus its listening socket, ready to
/// [`Server::run`]. Splitting "bind" from "run" lets a caller (or a test) learn
/// the actual address before the accept loop begins.
pub struct Server {
    runtime: Arc<Runtime>,
    listener: TcpListener,
}

impl Server {
    /// Open every shard and bind the wire listener. Opens the data directory's
    /// shards first so a startup failure is reported before we advertise a port.
    pub fn bind(config: &ServerConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let runtime = Arc::new(Runtime::boot(config)?);
        let listener = TcpListener::bind(config.bind)?;
        Ok(Server { runtime, listener })
    }

    /// The address the wire listener is bound to.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Run the accept loop until the process is terminated. One thread per
    /// connection keeps the wire loop synchronous; a storage operation is never
    /// deferred to an async task (ADR-008).
    pub fn run(self) -> std::io::Result<()> {
        let Server { runtime, listener } = self;
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let runtime = Arc::clone(&runtime);
                    let _ = thread::Builder::new()
                        .name("redunt-conn".into())
                        .spawn(move || serve_connection(stream, runtime));
                }
                Err(err) => eprintln!("[redunt-server] accept error: {err}"),
            }
        }
        Ok(())
    }
}

/// Bind and serve a single-node database, blocking until the process ends.
pub fn serve(config: ServerConfig) -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::bind(&config)?;
    let addr = server.local_addr()?;
    println!(
        "[redunt-server] ReduntDB single-node ready (pid {}).",
        std::process::id()
    );
    println!(
        "[redunt-server] listening on {} (wire v{}), {} shard(s), data dir {}",
        addr,
        crate::protocol::WIRE_VERSION,
        config.shards,
        config.data_dir.display()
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

    fn runtime(dir: &std::path::Path, shards: usize) -> Runtime {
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
