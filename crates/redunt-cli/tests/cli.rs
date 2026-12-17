//! End-to-end CLI test (WS10/M10): boot a real `redunt-server` on an ephemeral
//! port and drive it through the CLI's `execute`, exactly as an operator would
//! over the wire. Also exercises the local backup/restore commands.

use std::net::SocketAddr;
use std::thread;

use redunt_cli::{execute, execute_with, parse, Command, Context};
use redunt_core::schema::ColumnId;
use redunt_core::Value;
use redunt_index::IndexKind;
use redunt_server::auth::AuthConfig;
use redunt_server::config::ServerConfig;
use redunt_server::protocol::{read_response, write_request, Request};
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

#[test]
fn cli_commands_against_a_live_server() {
    let tmp = tempfile::TempDir::new().unwrap();
    let addr = boot(tmp.path(), 2);

    assert_eq!(execute(Command::Ping { addr }).unwrap().trim(), "pong");

    let health = execute(Command::Health { addr }).unwrap();
    assert!(health.contains("shards: 2"));

    assert_eq!(
        execute(Command::Ready { addr }).unwrap().trim(),
        "ready: true"
    );

    let metrics = execute(Command::Metrics { addr }).unwrap();
    assert!(metrics.contains("redunt_shards 2"));

    let placement = execute(Command::Placement { addr }).unwrap();
    assert!(placement.contains("shards: 2"));

    assert_eq!(
        execute(Command::ProjectionLag { addr }).unwrap().trim(),
        "no maintained projections"
    );

    // No tables yet, so `tables` prints nothing (but succeeds).
    assert_eq!(execute(Command::Tables { addr }).unwrap(), "");
}

#[test]
fn cli_reflects_and_drives_index_ddl() {
    let tmp = tempfile::TempDir::new().unwrap();
    let addr = boot(tmp.path(), 1);

    // Seed a table with one row and one index through the raw protocol.
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let mut send = |req: &Request| {
        write_request(&mut s, req).unwrap();
        read_response(&mut s).unwrap().unwrap()
    };
    let _ = send(&Request::CreateTable {
        name: "users".into(),
    });
    let _ = send(&Request::Insert {
        table: "users".into(),
        records: vec![vec![(ColumnId(2), Value::Int(7))]],
    });
    let _ = send(&Request::CreateIndex {
        table: "users".into(),
        index_id: 0,
        kind: IndexKind::Ordered,
        columns: vec![ColumnId(2)],
    });

    // `indexes` reflects the real, server-allocated index.
    let out = execute(Command::Indexes {
        addr,
        table: "users".into(),
    })
    .unwrap();
    assert!(out.contains("index 1 ordered (2)"), "unexpected: {out}");
    assert_eq!(
        execute(Command::Projections { addr }).unwrap().trim(),
        "no maintained projections"
    );

    // The CLI can create and drop an index too.
    let created = execute(Command::CreateIndex {
        addr,
        table: "users".into(),
        index_id: 0,
        kind: IndexKind::Hash,
        columns: vec![ColumnId(3)],
    })
    .unwrap();
    assert!(created.contains("created index 2"), "unexpected: {created}");
    let dropped = execute(Command::DropIndex {
        addr,
        table: "users".into(),
        index_id: 2,
    })
    .unwrap();
    assert!(dropped.contains("dropped: true"), "unexpected: {dropped}");

    // Dropping a projection that does not exist is a clean `false`, not an error.
    let none = execute(Command::DropProjection {
        addr,
        name: "ghost".into(),
    })
    .unwrap();
    assert!(none.contains("dropped: false"), "unexpected: {none}");
}

#[test]
fn cli_backup_restore_roundtrip() {
    let src = tempfile::TempDir::new().unwrap();
    std::fs::write(src.path().join("a.txt"), b"hello").unwrap();
    std::fs::create_dir(src.path().join("sub")).unwrap();
    std::fs::write(src.path().join("sub/b.bin"), [0u8, 1, 2, 3]).unwrap();

    let arch_dir = tempfile::TempDir::new().unwrap();
    let archive = arch_dir.path().join("snap.bak");

    let out = execute(Command::Backup {
        dir: src.path().to_path_buf(),
        out: archive.clone(),
    })
    .unwrap();
    assert!(out.contains("backed up 2 file(s)"));

    let dst = tempfile::TempDir::new().unwrap();
    let out = execute(Command::Restore {
        archive,
        dir: dst.path().to_path_buf(),
    })
    .unwrap();
    assert!(out.contains("restored 2 file(s)"));
    assert_eq!(std::fs::read(dst.path().join("a.txt")).unwrap(), b"hello");
    assert_eq!(
        std::fs::read(dst.path().join("sub/b.bin")).unwrap(),
        [0u8, 1, 2, 3]
    );
}

#[test]
fn parse_routes_server_and_local_commands() {
    assert_eq!(parse(&[]).unwrap(), Command::Help);
    assert!(matches!(
        parse(&["backup".into()]).unwrap_err(),
        redunt_cli::CliError::Usage(_)
    ));
}

/// Boot a server that requires authentication as `alice`/`s3cret`.
fn boot_authed(dir: &std::path::Path) -> SocketAddr {
    let mut cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), 2, 8).unwrap();
    cfg.auth = AuthConfig::required([("alice", "s3cret")]).unwrap();
    let server = Server::bind(&cfg).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let _ = server.run();
    });
    addr
}

#[test]
fn cli_authenticates_against_a_hardened_server() {
    let tmp = tempfile::TempDir::new().unwrap();
    let addr = boot_authed(tmp.path());

    // Anonymous access to a hardened server is refused.
    assert!(matches!(
        execute(Command::Ping { addr }),
        Err(redunt_cli::CliError::Server(_))
    ));

    // Supplying credentials authenticates and the command succeeds over the wire.
    let ctx = Context::credentials("alice", "s3cret");
    assert_eq!(
        execute_with(Command::Ping { addr }, &ctx).unwrap().trim(),
        "pong"
    );

    // Wrong credentials are refused too.
    let bad = Context::credentials("alice", "nope");
    assert!(matches!(
        execute_with(Command::Ping { addr }, &bad),
        Err(redunt_cli::CliError::Server(_))
    ));
}
