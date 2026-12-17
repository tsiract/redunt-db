//! End-to-end wire authentication test (P1.4c): boot a real server that requires
//! authentication and drive it over TCP exactly as a client would — including
//! the raw bytes of the challenge-response handshake.

use std::net::{SocketAddr, TcpStream};
use std::thread;

use redunt_server::auth::{proof, AuthConfig, NONCE_BYTES};
use redunt_server::config::ServerConfig;
use redunt_server::protocol::{read_response, write_request, ErrorCode, Request, Response};
use redunt_server::runtime::Server;

/// Boot a server on an ephemeral port and return its address. The accept loop is
/// detached; the socket stays open for the duration of the process.
fn boot(dir: &std::path::Path, auth: Option<AuthConfig>) -> SocketAddr {
    let mut cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), 2, 8).unwrap();
    if let Some(auth) = auth {
        cfg.auth = auth;
    }
    let server = Server::bind(&cfg).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let _ = server.run();
    });
    addr
}

/// A required-authentication config with a single user.
fn required() -> AuthConfig {
    AuthConfig::required([("alice", "s3cret")]).unwrap()
}

/// Run the full handshake with `user`/`password`, asserting the outcome. On
/// success the connection is authenticated and ready for requests.
fn authenticate(stream: &mut TcpStream, user: &str, password: &str, expect_ok: bool) {
    write_request(stream, &Request::AuthStart).unwrap();
    let nonce = match read_response(stream).unwrap().unwrap() {
        Response::AuthChallenge { nonce } => nonce,
        other => panic!("expected challenge, got {other:?}"),
    };
    assert_eq!(nonce.len(), NONCE_BYTES);
    let proof = proof(password.as_bytes(), &nonce).to_vec();
    write_request(
        stream,
        &Request::Authenticate {
            user: user.into(),
            proof,
        },
    )
    .unwrap();
    let resp = read_response(stream).unwrap().unwrap();
    if expect_ok {
        assert_eq!(resp, Response::AuthOk);
    } else {
        match resp {
            Response::Error { code, .. } => assert_eq!(code, ErrorCode::Unauthorized as u16),
            other => panic!("expected Unauthorized, got {other:?}"),
        }
    }
}

#[test]
fn unauthenticated_requests_are_rejected() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), Some(required()));
    let mut c = TcpStream::connect(addr).unwrap();

    // Sending a request without first authenticating is refused, not served.
    write_request(&mut c, &Request::Ping).unwrap();
    match read_response(&mut c).unwrap() {
        Some(Response::Error { code, .. }) => assert_eq!(code, ErrorCode::Unauthorized as u16),
        other => panic!("expected Unauthorized, got {other:?}"),
    }
}

#[test]
fn correct_credentials_authenticate_and_serve() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), Some(required()));
    let mut c = TcpStream::connect(addr).unwrap();

    authenticate(&mut c, "alice", "s3cret", true);

    // The authenticated session carries on as a normal one.
    write_request(&mut c, &Request::Ping).unwrap();
    assert_eq!(read_response(&mut c).unwrap(), Some(Response::Pong));

    write_request(
        &mut c,
        &Request::CreateTable {
            name: "users".into(),
        },
    )
    .unwrap();
    assert!(matches!(
        read_response(&mut c).unwrap(),
        Some(Response::TableCreated { .. })
    ));
}

#[test]
fn wrong_password_and_unknown_user_are_rejected() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), Some(required()));

    // The right user with the wrong secret fails.
    let mut a = TcpStream::connect(addr).unwrap();
    authenticate(&mut a, "alice", "wrong", false);

    // An unknown user fails.
    let mut b = TcpStream::connect(addr).unwrap();
    authenticate(&mut b, "carol", "s3cret", false);
}

#[test]
fn a_proof_over_a_different_nonce_is_a_replay_and_fails() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), Some(required()));
    let mut c = TcpStream::connect(addr).unwrap();

    // Get a challenge, but answer it with a proof computed over another nonce:
    // the server recomputes against *its* nonce, so this must not verify.
    write_request(&mut c, &Request::AuthStart).unwrap();
    let _ = read_response(&mut c).unwrap().unwrap(); // discard the real nonce
    let forged = proof(b"s3cret", b"a-different-nonce").to_vec();
    write_request(
        &mut c,
        &Request::Authenticate {
            user: "alice".into(),
            proof: forged,
        },
    )
    .unwrap();
    match read_response(&mut c).unwrap() {
        Some(Response::Error { code, .. }) => assert_eq!(code, ErrorCode::Unauthorized as u16),
        other => panic!("expected Unauthorized, got {other:?}"),
    }
}

#[test]
fn a_server_without_auth_answers_authstart_with_authok() {
    let dir = tempfile::TempDir::new().unwrap();
    let addr = boot(dir.path(), None);
    let mut c = TcpStream::connect(addr).unwrap();

    // A client that offers to authenticate against a no-auth server is
    // acknowledged, then served normally.
    write_request(&mut c, &Request::AuthStart).unwrap();
    assert_eq!(read_response(&mut c).unwrap(), Some(Response::AuthOk));
    write_request(&mut c, &Request::Ping).unwrap();
    assert_eq!(read_response(&mut c).unwrap(), Some(Response::Pong));
}
