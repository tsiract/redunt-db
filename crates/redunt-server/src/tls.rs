//! Wire transport encryption (P1.4d).
//!
//! TLS is the layer *beneath* the (already authenticated) wire protocol: a
//! connection is encrypted first, then the P1.4c challenge-response handshake
//! runs over the encrypted stream. Nothing in the wire framing changes — it is
//! already generic over any `Read`/`Write` byte stream — so an encrypted
//! connection is the very same conversation carried over a
//! [`rustls::StreamOwned`].
//!
//! Plaintext remains the default so `make dev` and the existing tests need no
//! environment at all. Setting `REDUNT_TLS_CERT` **and** `REDUNT_TLS_KEY` on the
//! server turns the listener into a TLS listener; a client verifies it with the
//! CA certificate named by `REDUNT_TLS_CA` (or the CLI's `--tls-ca`).
//!
//! The stack is [`rustls`] with its pure-Rust `ring` provider and PEM inputs are
//! read with [`rustls_pemfile`]. No bespoke cryptography is involved.

use std::io::{BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::client::ClientConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::server::ServerConfig;
use rustls::RootCertStore;

/// A TLS configuration or connection failure.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// `REDUNT_TLS_CERT` and `REDUNT_TLS_KEY` were not set together.
    #[error("REDUNT_TLS_CERT and REDUNT_TLS_KEY must be set together (or neither)")]
    Incomplete,
    /// A PEM file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying IO failure.
        source: std::io::Error,
    },
    /// A PEM file contained no certificate.
    #[error("no certificate found in {0}")]
    NoCertificate(PathBuf),
    /// A PEM file contained no private key.
    #[error("no private key found in {0}")]
    NoKey(PathBuf),
    /// rustls rejected the supplied certificate or key.
    #[error("invalid TLS material: {0}")]
    Invalid(String),
    /// A server name could not be derived from the target address.
    #[error("cannot derive a server name from {0}")]
    ServerName(SocketAddr),
    /// A socket/IO failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A rustls-level failure.
    #[error("tls: {0}")]
    Rustls(#[from] rustls::Error),
}

/// A byte stream that is both readable and writable — the trait the wire
/// protocol needs. Implemented by a plain `TcpStream` and by a TLS stream, so a
/// caller can treat both uniformly behind `Box<dyn ReadWrite>`.
pub trait ReadWrite: Read + Write {}

impl<T: Read + Write> ReadWrite for T {}

/// Whether the wire is wrapped in TLS, and, when it is, where the server's
/// certificate chain and private key live. Disabled by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TlsConfig {
    /// The wire is plaintext (the default; no environment required).
    #[default]
    Disabled,
    /// The wire is TLS; the server presents `cert` (a PEM chain) with `key`.
    Enabled {
        /// Path to the PEM certificate chain.
        cert: PathBuf,
        /// Path to the PEM private key.
        key: PathBuf,
    },
}

impl TlsConfig {
    /// TLS disabled (plaintext).
    pub fn disabled() -> Self {
        TlsConfig::Disabled
    }

    /// TLS enabled with the given certificate chain and key files.
    pub fn enabled(cert: impl Into<PathBuf>, key: impl Into<PathBuf>) -> Self {
        TlsConfig::Enabled {
            cert: cert.into(),
            key: key.into(),
        }
    }

    /// Whether the wire is wrapped in TLS.
    pub fn is_enabled(&self) -> bool {
        matches!(self, TlsConfig::Enabled { .. })
    }

    /// Read the configuration from the environment.
    ///
    /// - `REDUNT_TLS_CERT` — a PEM certificate chain the server presents.
    /// - `REDUNT_TLS_KEY` — the matching PEM private key.
    ///
    /// Both must be set together; setting one without the other is an error so a
    /// half-configured deployment fails loudly instead of silently serving
    /// plaintext.
    pub fn from_env() -> Result<Self, TlsError> {
        match (
            std::env::var_os("REDUNT_TLS_CERT"),
            std::env::var_os("REDUNT_TLS_KEY"),
        ) {
            (None, None) => Ok(TlsConfig::Disabled),
            (Some(cert), Some(key)) => Ok(TlsConfig::enabled(cert, key)),
            _ => Err(TlsError::Incomplete),
        }
    }

    /// Build the server-side rustls configuration, or `None` when disabled.
    pub fn server_config(&self) -> Result<Option<Arc<ServerConfig>>, TlsError> {
        match self {
            TlsConfig::Disabled => Ok(None),
            TlsConfig::Enabled { cert, key } => Ok(Some(server_config_from_pem(cert, key)?)),
        }
    }
}

/// Build a server TLS configuration from a PEM certificate chain and key.
pub fn server_config_from_pem(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, TlsError> {
    let certs = load_certs(cert)?;
    let key = load_key(key)?;
    let config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(Arc::new(config))
}

/// Build a client TLS configuration that trusts the CA certificate(s) in `ca`.
pub fn client_config_from_ca(ca: &Path) -> Result<Arc<ClientConfig>, TlsError> {
    let mut roots = RootCertStore::empty();
    for cert in load_certs(ca)? {
        roots
            .add(cert)
            .map_err(|err| TlsError::Invalid(err.to_string()))?;
    }
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Connect to `addr` over TLS, verifying the server against the CA in `ca`.
///
/// The server name is the IP literal of `addr`, which the server's certificate
/// must name in its subject alternative names.
pub fn client_connect(addr: SocketAddr, ca: &Path) -> Result<Box<dyn ReadWrite>, TlsError> {
    let stream = TcpStream::connect(addr)?;
    let config = client_config_from_ca(ca)?;
    let name =
        ServerName::try_from(addr.ip().to_string()).map_err(|_| TlsError::ServerName(addr))?;
    let conn = rustls::ClientConnection::new(config, name)?;
    Ok(Box::new(rustls::StreamOwned::new(conn, stream)))
}

/// The rustls `ring` provider, constructed explicitly so no process-global
/// default is required and the heavy aws-lc-rs C/asm toolchain is never pulled
/// in.
///
/// rustls 0.23.49 marks the `ring` `default_provider` deprecated only because it
/// lacks post-quantum key exchange; there is no non-deprecated replacement for a
/// pure-Rust provider at this version, and PQ is out of scope for P1.4d, so the
/// allow is deliberate rather than a shortcut.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Read every PEM certificate in `path`.
fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let file = std::fs::File::open(path).map_err(|source| TlsError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| TlsError::Read {
            path: path.to_path_buf(),
            source,
        })?;
    if certs.is_empty() {
        return Err(TlsError::NoCertificate(path.to_path_buf()));
    }
    Ok(certs)
}

/// Read the first PEM private key in `path`.
fn load_key(path: &Path) -> Result<PrivateKeyDer<'static>, TlsError> {
    let file = std::fs::File::open(path).map_err(|source| TlsError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    rustls_pemfile::private_key(&mut reader)
        .map_err(|source| TlsError::Read {
            path: path.to_path_buf(),
            source,
        })?
        .ok_or_else(|| TlsError::NoKey(path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_and_when_the_environment_is_clear() {
        assert!(!TlsConfig::default().is_enabled());
        assert!(!TlsConfig::disabled().is_enabled());
        assert!(TlsConfig::enabled("cert.pem", "key.pem").is_enabled());
        assert!(TlsConfig::disabled().server_config().unwrap().is_none());
    }

    #[test]
    fn a_missing_certificate_file_is_reported() {
        let missing = PathBuf::from("/nonexistent/redunt-test-cert.pem");
        assert!(matches!(
            server_config_from_pem(&missing, &missing),
            Err(TlsError::Read { .. })
        ));
    }
}
