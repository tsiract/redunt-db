//! End-to-end DDL test (WS3/WS5/WS6, P1.1): drive index and projection DDL over
//! the real wire protocol and prove that a created index is **used** by a later
//! query and a created projection is **incrementally maintained** with lag read
//! from real state.
//!
//! This boots a real server on an ephemeral port and speaks the length-prefixed
//! protocol over TCP, exactly as a client would — no in-process shortcuts.

use std::net::{SocketAddr, TcpStream};
use std::thread;

use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
use redunt_core::Value;
use redunt_index::IndexKind;
use redunt_projection::{
    FieldOrigin, OutputField, ProjectionDefinition, ProjectionId, ProjectionKind,
};
use redunt_server::config::ServerConfig;
use redunt_server::protocol::{read_response, write_request, CmpOp, Request, Response, WireCmp};
use redunt_server::runtime::Server;
use redunt_server::shard::table_id_for;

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

/// A row projection over the `users` table: one output row per user, carrying
/// the user id and the `age` column (column 2).
fn users_row_projection(name: &str) -> Vec<u8> {
    ProjectionDefinition::builder(ProjectionId(0), name)
        .unwrap()
        .kind(ProjectionKind::Row)
        .anchor("users")
        .source("users", table_id_for("users"))
        .field(OutputField {
            name: "user_id".into(),
            ty: ColumnType::Uuid,
            nullable: false,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ID_COLUMN,
            },
        })
        .field(OutputField {
            name: "age".into(),
            ty: ColumnType::Int,
            nullable: true,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ColumnId(2),
            },
        })
        .primary_key(vec!["user_id".into()])
        .build()
        .unwrap()
        .encode()
}

/// Insert `ages` into `users`, returning the assigned record ids.
fn insert_users(c: &mut TcpStream, ages: &[i64]) -> Vec<redunt_core::RecordId> {
    let records = ages
        .iter()
        .map(|age| vec![(ColumnId(2), Value::Int(*age))])
        .collect();
    match call(
        c,
        &Request::Insert {
            table: "users".into(),
            records,
        },
    ) {
        Response::Inserted(ids) => ids,
        other => panic!("expected Inserted, got {other:?}"),
    }
}

#[test]
fn index_ddl_is_used_by_a_later_query() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 1);
    let mut c = connect(addr);

    let _ = call(
        &mut c,
        &Request::CreateTable {
            name: "users".into(),
        },
    );
    assert_eq!(insert_users(&mut c, &[10, 20, 30]).len(), 3);

    // Create an ordered index on column 2; the server allocates the index id.
    match call(
        &mut c,
        &Request::CreateIndex {
            table: "users".into(),
            index_id: 0,
            kind: IndexKind::Ordered,
            columns: vec![ColumnId(2)],
        },
    ) {
        Response::IndexCreated { index_id } => assert_eq!(index_id, 1),
        other => panic!("expected IndexCreated, got {other:?}"),
    }

    // The list view reflects the real index (id, kind, columns).
    match call(
        &mut c,
        &Request::ListIndexes {
            table: "users".into(),
        },
    ) {
        Response::Indexes(ix) => {
            assert_eq!(ix.len(), 1);
            assert_eq!(ix[0].index_id, 1);
            assert_eq!(ix[0].kind, IndexKind::Ordered);
            assert_eq!(ix[0].columns, vec![ColumnId(2)]);
        }
        other => panic!("expected Indexes, got {other:?}"),
    }

    // An equality query returns exactly the matching row. `scanned == 1` proves
    // the index served it: a full scan would have examined all three rows.
    match call(
        &mut c,
        &Request::Query {
            table: "users".into(),
            predicate: vec![WireCmp {
                column: ColumnId(2),
                op: CmpOp::Eq,
                value: Some(Value::Int(20)),
            }],
            sort: vec![],
            limit: None,
            cursor: None,
        },
    ) {
        Response::Page(p) => {
            assert_eq!(p.rows.len(), 1);
            assert_eq!(p.scanned, 1, "the index must serve the equality predicate");
        }
        other => panic!("expected Page, got {other:?}"),
    }

    // Dropping the index removes it from the list.
    match call(
        &mut c,
        &Request::DropIndex {
            table: "users".into(),
            index_id: 1,
        },
    ) {
        Response::IndexDropped { dropped } => assert!(dropped),
        other => panic!("expected IndexDropped, got {other:?}"),
    }
    match call(
        &mut c,
        &Request::ListIndexes {
            table: "users".into(),
        },
    ) {
        Response::Indexes(ix) => assert!(ix.is_empty()),
        other => panic!("expected Indexes, got {other:?}"),
    }
}

#[test]
fn projection_ddl_is_created_and_incrementally_maintained() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 1);
    let mut c = connect(addr);

    let _ = call(
        &mut c,
        &Request::CreateTable {
            name: "users".into(),
        },
    );
    assert_eq!(insert_users(&mut c, &[10, 20, 30]).len(), 3);

    // Create and immediately backfill the projection: three users at build time.
    match call(
        &mut c,
        &Request::CreateProjection {
            table: "users".into(),
            definition: users_row_projection("users_view"),
            build: true,
        },
    ) {
        Response::ProjectionCreated { id, rows } => {
            assert_eq!(id, 1);
            assert_eq!(rows, 3, "the backfill must materialize every existing row");
        }
        other => panic!("expected ProjectionCreated, got {other:?}"),
    }

    // A later write is applied incrementally, so the projection has four rows and
    // no pending changes — lag is derived from real state, not asserted.
    assert_eq!(insert_users(&mut c, &[40]).len(), 1);
    match call(&mut c, &Request::ListProjections) {
        Response::Projections(ps) => {
            assert_eq!(ps.len(), 1);
            assert_eq!(ps[0].name, "users_view");
            assert_eq!(ps[0].state, "READY");
            assert_eq!(ps[0].rows, 4, "the new row must be maintained in");
            assert_eq!(ps[0].pending_changes, 0);
            assert_eq!(ps[0].failed_update_count, 0);
        }
        other => panic!("expected Projections, got {other:?}"),
    }

    // The lag view is derived from the same real state.
    match call(&mut c, &Request::ProjectionLag) {
        Response::ProjectionLag(lags) => {
            assert_eq!(lags.len(), 1);
            assert_eq!(lags[0].name, "users_view");
            assert_eq!(lags[0].pending_changes, 0);
        }
        other => panic!("expected ProjectionLag, got {other:?}"),
    }

    // Drop by name; it disappears from the listing.
    match call(
        &mut c,
        &Request::DropProjection {
            name: "users_view".into(),
        },
    ) {
        Response::ProjectionDropped { dropped } => assert!(dropped),
        other => panic!("expected ProjectionDropped, got {other:?}"),
    }
    match call(&mut c, &Request::ListProjections) {
        Response::Projections(ps) => assert!(ps.is_empty()),
        other => panic!("expected Projections, got {other:?}"),
    }
}
