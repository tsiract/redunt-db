//! End-to-end connection-pool test (P1.4e): a real server serves every
//! connection through the bounded pool and publishes the pool's live state on
//! the metrics endpoint.

use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::Duration;

use redunt_server::config::ServerConfig;
use redunt_server::protocol::{read_response, write_request, Request, Response};
use redunt_server::runtime::Server;

/// Boot a server with a fixed connection-pool cap on an ephemeral port. The
/// accept loop is detached; the socket stays open for the process's lifetime.
fn boot(dir: &std::path::Path, max_connections: usize) -> SocketAddr {
    let mut cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), 2, 8).unwrap();
    cfg.max_connections = max_connections;
    let server = Server::bind(&cfg).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let _ = server.run();
    });
    addr
}

/// Send one request and return the next response.
fn call(stream: &mut TcpStream, req: &Request) -> Response {
    write_request(stream, req).unwrap();
    read_response(stream).unwrap().unwrap()
}

#[test]
fn pool_serves_connections_and_reports_metrics() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 4);

    let mut c = TcpStream::connect(addr).unwrap();
    assert_eq!(call(&mut c, &Request::Ping), Response::Pong);

    match call(&mut c, &Request::Metrics) {
        Response::Metrics(text) => {
            assert!(
                text.contains("redunt_connections_max 4\n"),
                "cap missing: {text}"
            );
            // Exactly the one connection (this one) has been accepted and is
            // being served by exactly one worker.
            assert!(
                text.contains("redunt_connections_accepted_total 1\n"),
                "accepted missing: {text}"
            );
            assert!(
                text.contains("redunt_connections_active 1\n"),
                "active missing: {text}"
            );
            assert!(
                text.contains("redunt_connections_workers 1\n"),
                "workers missing: {text}"
            );
        }
        other => panic!("expected metrics, got {other:?}"),
    }
}

#[test]
fn pool_reuses_workers_across_sequential_connections() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), 2);

    // Five sequential connections, each opened, used, and closed before the next.
    for _ in 0..5 {
        let mut c = TcpStream::connect(addr).unwrap();
        assert_eq!(call(&mut c, &Request::Ping), Response::Pong);
        drop(c);
    }
    // Let the worker settle back to idle.
    thread::sleep(Duration::from_millis(20));

    let mut c = TcpStream::connect(addr).unwrap();
    assert_eq!(call(&mut c, &Request::Ping), Response::Pong);
    match call(&mut c, &Request::Metrics) {
        Response::Metrics(text) => {
            // Six connections accepted, but at most the cap (2) of workers.
            assert!(
                text.contains("redunt_connections_accepted_total 6\n"),
                "accepted missing: {text}"
            );
            let workers = metric_value(&text, "redunt_connections_workers");
            assert!(workers <= 2, "workers {workers} exceeded the cap");
        }
        other => panic!("expected metrics, got {other:?}"),
    }
}

/// Read the integer value of a single-sample metric line.
fn metric_value(text: &str, name: &str) -> i64 {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("metric {name} not found in: {text}"))
}
