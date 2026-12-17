//! End-to-end wire TLS test (P1.4d): boot a real server whose listener is
//! wrapped in TLS and drive it exactly as a client would — including the
//! negative cases (an untrusted CA, and a plaintext client).

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};
use redunt_server::config::ServerConfig;
use redunt_server::protocol::{read_response, write_request, Request, Response};
use redunt_server::runtime::Server;
use redunt_server::tls::{client_connect, TlsConfig};

/// A generated test PKI: a CA that signs one server certificate valid for
/// `127.0.0.1`, all written to PEM files under a temp directory it owns.
struct Pki {
    ca: PathBuf,
    cert: PathBuf,
    key: PathBuf,
    _dir: tempfile::TempDir,
}

/// Generate a CA and a `127.0.0.1` server certificate signed by it.
fn pki() -> Pki {
    let dir = tempfile::TempDir::new().unwrap();

    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "ReduntDB Test CA");
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let server_key = KeyPair::generate().unwrap();
    let mut server_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    server_params
        .distinguished_name
        .push(DnType::CommonName, "redunt-server");
    server_params.subject_alt_names = vec![SanType::IpAddress("127.0.0.1".parse().unwrap())];
    let server_cert = server_params
        .signed_by(&server_key, &ca_cert, &ca_key)
        .unwrap();

    let ca = dir.path().join("ca.pem");
    let cert = dir.path().join("server.pem");
    let key = dir.path().join("server.key");
    std::fs::write(&ca, ca_cert.pem()).unwrap();
    std::fs::write(&cert, server_cert.pem()).unwrap();
    std::fs::write(&key, server_key.serialize_pem()).unwrap();

    Pki {
        ca,
        cert,
        key,
        _dir: dir,
    }
}

/// Boot a server with the given TLS configuration on an ephemeral port.
fn boot(dir: &Path, tls: TlsConfig) -> SocketAddr {
    let mut cfg =
        ServerConfig::new("127.0.0.1:0".parse().unwrap(), dir.to_path_buf(), 2, 8).unwrap();
    cfg.tls = tls;
    let server = Server::bind(&cfg).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let _ = server.run();
    });
    addr
}

#[test]
fn tls_round_trip_serves_requests() {
    let data = tempfile::TempDir::new().unwrap();
    let keys = pki();
    let addr = boot(
        data.path(),
        TlsConfig::enabled(keys.cert.clone(), keys.key.clone()),
    );

    // A client that trusts the CA completes the handshake and is served over the
    // encrypted channel.
    let mut c = client_connect(addr, &keys.ca).unwrap();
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
fn an_untrusted_ca_cannot_verify_the_server() {
    let data = tempfile::TempDir::new().unwrap();
    let server_keys = pki();
    let addr = boot(
        data.path(),
        TlsConfig::enabled(server_keys.cert.clone(), server_keys.key.clone()),
    );

    // A different, unrelated CA does not verify the server certificate, so the
    // handshake fails and no request is ever served.
    let other = pki();
    let mut c = client_connect(addr, &other.ca).unwrap();
    let served = write_request(&mut c, &Request::Ping).is_ok()
        && matches!(read_response(&mut c), Ok(Some(Response::Pong)));
    assert!(!served, "an untrusted CA must not verify the server");
}

#[test]
fn a_plaintext_client_cannot_speak_to_a_tls_server() {
    let data = tempfile::TempDir::new().unwrap();
    let keys = pki();
    let addr = boot(
        data.path(),
        TlsConfig::enabled(keys.cert.clone(), keys.key.clone()),
    );

    // A raw plaintext request is not a TLS ClientHello, so the listener never
    // serves it: the read either errors or returns EOF, but never a Pong.
    let mut c = TcpStream::connect(addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = write_request(&mut c, &Request::Ping);
    assert!(
        !matches!(read_response(&mut c), Ok(Some(Response::Pong))),
        "a plaintext client must not be served by a TLS listener"
    );
}
