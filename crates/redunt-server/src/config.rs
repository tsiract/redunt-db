//! Server configuration (WS6/M6).
//!
//! Phase 0 keeps configuration to environment variables plus defaults — no config
//! file format is fixed yet (`phase-1-roadmap.md` WS10 owns structured config).
//! Every knob has a safe default so `make dev` needs no environment at all.

use std::net::SocketAddr;
use std::path::PathBuf;

use redunt_query::QueryLimits;

use crate::auth::AuthConfig;
use crate::logging::LoggingConfig;
use crate::tls::TlsConfig;

/// Runtime and wire configuration for one single-node `redunt-server` process.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Address the wire listener binds (`DEV_BIND`, default `127.0.0.1:7878`).
    pub bind: SocketAddr,
    /// Data directory (`DEV_DIR`, default `.redunt-dev`). One redb file per shard.
    pub data_dir: PathBuf,
    /// Number of shards (`REDUNT_SHARDS`, default = available parallelism, capped).
    pub shards: usize,
    /// Bounded per-shard inbox depth (`REDUNT_QUEUE_DEPTH`, default 1024). This is
    /// the backpressure seam of ADR-008: a full inbox blocks the producer.
    pub queue_depth: usize,
    /// Per-query resource ceilings handed to the query executor.
    pub limits: QueryLimits,
    /// Structured-logging configuration (`REDUNT_LOG`/`RUST_LOG` +
    /// `REDUNT_LOG_FORMAT`). Used by [`crate::logging::init`] at startup.
    pub logging: LoggingConfig,
    /// Wire-authentication configuration (`REDUNT_AUTH` + `REDUNT_AUTH_USERS`).
    /// Default is disabled so `make dev` needs no environment (P1.4c).
    pub auth: AuthConfig,
    /// Wire-transport encryption (`REDUNT_TLS_CERT` + `REDUNT_TLS_KEY`). Default
    /// is plaintext so `make dev` needs no environment (P1.4d).
    pub tls: TlsConfig,
    /// Maximum concurrent client connections served by the connection pool
    /// (`REDUNT_MAX_CONNECTIONS`, default 64). Bounds the number of connection
    /// worker threads (P1.4e).
    pub max_connections: usize,
    /// Bounded backlog of accepted-but-unserved connections
    /// (`REDUNT_CONNECTION_BACKLOG`, default 256). A full backlog blocks the
    /// accept loop — the pool's second bound (P1.4e).
    pub connection_backlog: usize,
}

/// The default wire port.
pub const DEFAULT_PORT: u16 = 7878;
/// Default per-shard inbox depth.
pub const DEFAULT_QUEUE_DEPTH: usize = 1024;
/// Default maximum concurrent connections served by the pool (P1.4e).
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;
/// Default bounded backlog of accepted-but-unserved connections (P1.4e).
pub const DEFAULT_CONNECTION_BACKLOG: usize = 256;

impl ServerConfig {
    /// Build a config from the environment, filling gaps with defaults.
    ///
    /// Recognised variables: `DEV_BIND` (a full `host:port`, wins over `DEV_PORT`),
    /// `DEV_PORT` (a bare port, as `make dev` exports it), `DEV_DIR`,
    /// `REDUNT_SHARDS`, `REDUNT_QUEUE_DEPTH`, `REDUNT_MAX_CONNECTIONS`,
    /// `REDUNT_CONNECTION_BACKLOG`.
    pub fn from_env() -> Result<Self, ConfigError> {
        let bind = match std::env::var("DEV_BIND") {
            Ok(raw) => raw.parse().map_err(|_| ConfigError::Bind(raw))?,
            Err(_) => {
                let port = match std::env::var("DEV_PORT") {
                    Ok(raw) => raw.parse().map_err(|_| ConfigError::Bind(raw))?,
                    Err(_) => DEFAULT_PORT,
                };
                SocketAddr::from(([127, 0, 0, 1], port))
            }
        };
        let data_dir = std::env::var("DEV_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(".redunt-dev"));
        let shards = match std::env::var("REDUNT_SHARDS") {
            Ok(raw) => raw.parse().map_err(|_| ConfigError::Shards(raw))?,
            Err(_) => default_shard_count(),
        };
        let queue_depth = match std::env::var("REDUNT_QUEUE_DEPTH") {
            Ok(raw) => raw.parse().map_err(|_| ConfigError::QueueDepth(raw))?,
            Err(_) => DEFAULT_QUEUE_DEPTH,
        };
        let logging = LoggingConfig::from_env().map_err(|e| ConfigError::Logging(e.to_string()))?;
        let auth = AuthConfig::from_env().map_err(|e| ConfigError::Auth(e.to_string()))?;
        let tls = TlsConfig::from_env().map_err(|e| ConfigError::Tls(e.to_string()))?;
        let max_connections = match std::env::var("REDUNT_MAX_CONNECTIONS") {
            Ok(raw) => raw.parse().map_err(|_| ConfigError::MaxConnections(raw))?,
            Err(_) => DEFAULT_MAX_CONNECTIONS,
        };
        if max_connections == 0 {
            return Err(ConfigError::ZeroMaxConnections);
        }
        let connection_backlog = match std::env::var("REDUNT_CONNECTION_BACKLOG") {
            Ok(raw) => raw
                .parse()
                .map_err(|_| ConfigError::ConnectionBacklog(raw))?,
            Err(_) => DEFAULT_CONNECTION_BACKLOG,
        };
        if connection_backlog == 0 {
            return Err(ConfigError::ZeroConnectionBacklog);
        }
        let mut config = Self::new(bind, data_dir, shards, queue_depth)?;
        config.logging = logging;
        config.auth = auth;
        config.tls = tls;
        config.max_connections = max_connections;
        config.connection_backlog = connection_backlog;
        Ok(config)
    }

    /// Construct and validate a config.
    pub fn new(
        bind: SocketAddr,
        data_dir: PathBuf,
        shards: usize,
        queue_depth: usize,
    ) -> Result<Self, ConfigError> {
        if shards == 0 {
            return Err(ConfigError::ZeroShards);
        }
        if queue_depth == 0 {
            return Err(ConfigError::ZeroQueueDepth);
        }
        Ok(ServerConfig {
            bind,
            data_dir,
            shards,
            queue_depth,
            limits: QueryLimits::default(),
            logging: LoggingConfig::default(),
            auth: AuthConfig::disabled(),
            tls: TlsConfig::disabled(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            connection_backlog: DEFAULT_CONNECTION_BACKLOG,
        })
    }
}

/// A configuration error.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// `DEV_BIND` was not a valid socket address.
    #[error("invalid DEV_BIND: {0}")]
    Bind(String),
    /// `REDUNT_SHARDS` was not a positive integer.
    #[error("invalid REDUNT_SHARDS: {0}")]
    Shards(String),
    /// `REDUNT_QUEUE_DEPTH` was not a positive integer.
    #[error("invalid REDUNT_QUEUE_DEPTH: {0}")]
    QueueDepth(String),
    /// A shard count of zero is meaningless.
    #[error("shard count must be >= 1")]
    ZeroShards,
    /// A queue depth of zero would deadlock every producer.
    #[error("queue depth must be >= 1")]
    ZeroQueueDepth,
    /// The logging configuration was invalid.
    #[error("invalid logging configuration: {0}")]
    Logging(String),
    /// The wire-authentication configuration was invalid.
    #[error("invalid authentication configuration: {0}")]
    Auth(String),
    /// The wire-transport-encryption configuration was invalid.
    #[error("invalid TLS configuration: {0}")]
    Tls(String),
    /// `REDUNT_MAX_CONNECTIONS` was not a positive integer.
    #[error("invalid REDUNT_MAX_CONNECTIONS: {0}")]
    MaxConnections(String),
    /// `REDUNT_CONNECTION_BACKLOG` was not a positive integer.
    #[error("invalid REDUNT_CONNECTION_BACKLOG: {0}")]
    ConnectionBacklog(String),
    /// A connection cap of zero would serve no client.
    #[error("max connections must be >= 1")]
    ZeroMaxConnections,
    /// A backlog of zero would reject every accepted connection.
    #[error("connection backlog must be >= 1")]
    ZeroConnectionBacklog,
}

/// One shard per available core, capped so a tiny container does not spawn dozens
/// of idle threads.
fn default_shard_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_shards_and_queue() {
        let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
        assert!(matches!(
            ServerConfig::new(bind, "d".into(), 0, 10),
            Err(ConfigError::ZeroShards)
        ));
        assert!(matches!(
            ServerConfig::new(bind, "d".into(), 2, 0),
            Err(ConfigError::ZeroQueueDepth)
        ));
    }

    #[test]
    fn valid_config_roundtrips() {
        let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let cfg = ServerConfig::new(bind, "data".into(), 3, 16).unwrap();
        assert_eq!(cfg.shards, 3);
        assert_eq!(cfg.queue_depth, 16);
        assert_eq!(cfg.limits, QueryLimits::default());
        assert_eq!(cfg.max_connections, DEFAULT_MAX_CONNECTIONS);
        assert_eq!(cfg.connection_backlog, DEFAULT_CONNECTION_BACKLOG);
    }

    #[test]
    fn default_shard_count_is_at_least_one() {
        assert!(default_shard_count() >= 1);
    }
}
