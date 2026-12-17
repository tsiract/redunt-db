//! End-to-end wire test (WS6/M6): boot a real server on an ephemeral port and
//! drive it through the length-prefixed protocol over TCP.
//!
//! This exercises the whole stack — frame codec, runtime routing, shard
//! execution, transactions, and query execution — as a client would, with no
//! in-process shortcuts.

use std::net::{SocketAddr, TcpStream};
use std::thread;

use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_server::config::ServerConfig;
use redunt_server::protocol::{
    read_response, write_request, CmpOp, ErrorCode, Request, Response, WireCmp, WireSort,
};
use redunt_server::runtime::Server;

/// Boot a server on an ephemeral port and return its address. The accept loop is
/// detached; the socket stays open for the duration of the process.
fn boot(dir: &std::path::Path, shards: usize) -> SocketAddr {
    let cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), shards, 8).unwrap();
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
fn wire_session_creates_reads_updates_and_queries() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 2);
    let mut c = connect(addr);

    assert_eq!(call(&mut c, &Request::Ping), Response::Pong);
    match call(&mut c, &Request::Health) {
        Response::Health(h) => assert_eq!(h.shards, 2),
        other => panic!("expected health, got {other:?}"),
    }

    match call(
        &mut c,
        &Request::CreateTable {
            name: "users".into(),
        },
    ) {
        Response::TableCreated { .. } => {}
        other => panic!("expected table created, got {other:?}"),
    }

    let ids = match call(
        &mut c,
        &Request::Insert {
            table: "users".into(),
            records: vec![
                vec![
                    (ColumnId(2), Value::Int(30)),
                    (ColumnId(3), Value::String("ann".into())),
                ],
                vec![
                    (ColumnId(2), Value::Int(41)),
                    (ColumnId(3), Value::String("bob".into())),
                ],
            ],
        },
    ) {
        Response::Inserted(ids) => ids,
        other => panic!("expected inserted, got {other:?}"),
    };
    assert_eq!(ids.len(), 2);

    match call(
        &mut c,
        &Request::Get {
            table: "users".into(),
            id: ids[0],
        },
    ) {
        Response::Record(Some(r)) => assert_eq!(r.id, ids[0]),
        other => panic!("expected record, got {other:?}"),
    }

    // Predicate + descending sort.
    match call(
        &mut c,
        &Request::Query {
            table: "users".into(),
            predicate: vec![WireCmp {
                column: ColumnId(2),
                op: CmpOp::Ge,
                value: Some(Value::Int(30)),
            }],
            sort: vec![WireSort {
                column: ColumnId(2),
                ascending: false,
            }],
            limit: Some(10),
            cursor: None,
        },
    ) {
        Response::Page(p) => {
            assert_eq!(p.rows.len(), 2);
            let first_age = p.rows[0]
                .values
                .iter()
                .find(|(col, _)| *col == ColumnId(2))
                .map(|(_, v)| v.clone());
            assert_eq!(first_age, Some(Value::Int(41)));
        }
        other => panic!("expected page, got {other:?}"),
    }

    // Update then re-read.
    assert_eq!(
        call(
            &mut c,
            &Request::Update {
                table: "users".into(),
                id: ids[1],
                fields: vec![(ColumnId(2), Value::Int(42))],
            },
        ),
        Response::Updated
    );
    match call(
        &mut c,
        &Request::Get {
            table: "users".into(),
            id: ids[1],
        },
    ) {
        Response::Record(Some(r)) => {
            let age = r
                .fields
                .iter()
                .find(|(col, _)| *col == ColumnId(2))
                .map(|(_, v)| v.clone());
            assert_eq!(age, Some(Value::Int(42)));
        }
        other => panic!("expected record, got {other:?}"),
    }

    // Delete then re-read → gone.
    assert_eq!(
        call(
            &mut c,
            &Request::Delete {
                table: "users".into(),
                id: ids[0],
            },
        ),
        Response::Deleted
    );
    assert_eq!(
        call(
            &mut c,
            &Request::Get {
                table: "users".into(),
                id: ids[0],
            },
        ),
        Response::Record(None)
    );

    match call(&mut c, &Request::ListTables) {
        Response::Tables(names) => assert!(names.contains(&"users".to_string())),
        other => panic!("expected tables, got {other:?}"),
    }

    // Unknown table → typed error, not a panic or a hang.
    match call(
        &mut c,
        &Request::Get {
            table: "ghost".into(),
            id: RecordId::new_v7(),
        },
    ) {
        Response::Error { code, .. } => assert_eq!(code, ErrorCode::UnknownTable as u16),
        other => panic!("expected error, got {other:?}"),
    }
}

#[test]
fn a_second_connection_sees_committed_data() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 1);

    let mut a = connect(addr);
    let _ = call(&mut a, &Request::CreateTable { name: "t".into() });
    let ids = match call(
        &mut a,
        &Request::Insert {
            table: "t".into(),
            records: vec![vec![(ColumnId(2), Value::Int(1))]],
        },
    ) {
        Response::Inserted(ids) => ids,
        other => panic!("expected inserted, got {other:?}"),
    };

    let mut b = connect(addr);
    match call(
        &mut b,
        &Request::Get {
            table: "t".into(),
            id: ids[0],
        },
    ) {
        Response::Record(Some(r)) => assert_eq!(r.id, ids[0]),
        other => panic!("expected record on second connection, got {other:?}"),
    }
}
