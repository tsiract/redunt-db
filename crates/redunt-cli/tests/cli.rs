//! End-to-end CLI test (WS10/M10): boot a real `redunt-server` on an ephemeral
//! port and drive it through the CLI's `execute`, exactly as an operator would
//! over the wire. Also exercises the local backup/restore commands.

use std::net::SocketAddr;
use std::thread;

use redunt_cli::{execute, parse, Command};
use redunt_server::config::ServerConfig;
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
