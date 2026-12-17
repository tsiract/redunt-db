//! Server configuration (WS6/M6, hardened in P1.4f).
//!
//! Configuration is layered, lowest precedence first:
//!
//! 1. **Defaults** — every knob has a safe default, so `make dev` needs nothing
//!    set at all.
//! 2. **File** — an optional JSON file named by `REDUNT_CONFIG`, deserialized
//!    into a partial schema: naming only some knobs is fine and the rest fall
//!    through, while an unknown key is rejected so a typo fails startup loudly
//!    instead of being silently ignored.
//! 3. **Environment** — the `DEV_*`/`REDUNT_*` variables override the file.
//!
//! The merged result is then validated: a zero where a positive count is
//! required is an error, never a silent surprise. The file layer carries only
//! non-secret knobs, so credentials (`REDUNT_AUTH_USERS`) and key-material paths
//! stay in the environment, where an operator already keeps them.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use redunt_query::QueryLimits;
use serde::Deserialize;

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

/// The file layer of the configuration, read from the JSON file named by
/// `REDUNT_CONFIG`.
///
/// Every field is optional, so a partial file overrides only the knobs it names
/// and the rest fall through to the defaults. `deny_unknown_fields` turns a
/// misspelled key into a hard startup error rather than a silently ignored
/// setting. Only non-secret knobs live here — credentials and key-material paths
/// stay in the environment.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    /// Full listener address, e.g. `"0.0.0.0:7878"`.
    bind: Option<SocketAddr>,
    /// Data directory path.
    data_dir: Option<PathBuf>,
    /// Number of shards (must be >= 1).
    shards: Option<usize>,
    /// Bounded per-shard inbox depth (must be >= 1).
    queue_depth: Option<usize>,
    /// Maximum concurrent connections (must be >= 1).
    max_connections: Option<usize>,
    /// Bounded connection backlog (must be >= 1).
    connection_backlog: Option<usize>,
}

impl ServerConfig {
    /// The all-defaults configuration: the safe base every layer builds on.
    fn defaults() -> Self {
        ServerConfig {
            bind: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            data_dir: PathBuf::from(".redunt-dev"),
            shards: default_shard_count(),
            queue_depth: DEFAULT_QUEUE_DEPTH,
            limits: QueryLimits::default(),
            logging: LoggingConfig::default(),
            auth: AuthConfig::disabled(),
            tls: TlsConfig::disabled(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            connection_backlog: DEFAULT_CONNECTION_BACKLOG,
        }
    }

    /// Build the effective config from the process environment.
    ///
    /// Layers the three sources in order — defaults, then the JSON file named by
    /// `REDUNT_CONFIG` (if any), then the environment overrides — and validates
    /// the merge.
    ///
    /// Recognised variables: `DEV_BIND` (a full `host:port`, wins over
    /// `DEV_PORT`), `DEV_PORT` (a bare port, replacing the port of the address
    /// resolved so far), `DEV_DIR`, `REDUNT_SHARDS`, `REDUNT_QUEUE_DEPTH`,
    /// `REDUNT_MAX_CONNECTIONS`, `REDUNT_CONNECTION_BACKLOG`, `REDUNT_CONFIG`
    /// (the file path), plus the logging, authentication and TLS variables their
    /// own modules read.
    pub fn from_env() -> Result<Self, ConfigError> {
        let mut config = Self::defaults();
        if let Some(path) = std::env::var_os("REDUNT_CONFIG") {
            config.apply_file(Path::new(&path))?;
        }
        config.apply_env()?;
        config.validate()?;
        Ok(config)
    }

    /// Construct and validate a config.
    pub fn new(
        bind: SocketAddr,
        data_dir: PathBuf,
        shards: usize,
        queue_depth: usize,
    ) -> Result<Self, ConfigError> {
        let config = ServerConfig {
            bind,
            data_dir,
            shards,
            queue_depth,
            ..Self::defaults()
        };
        config.validate()?;
        Ok(config)
    }

    /// Apply the JSON file layer, reading it from `path`.
    fn apply_file(&mut self, path: &Path) -> Result<(), ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::ConfigFile {
            path: path.to_path_buf(),
            source,
        })?;
        let file: FileConfig =
            serde_json::from_str(&text).map_err(|source| ConfigError::ConfigFileParse {
                path: path.to_path_buf(),
                reason: source.to_string(),
            })?;
        self.merge(file);
        Ok(())
    }

    /// Fold the file's set knobs into this config; unset knobs are untouched.
    fn merge(&mut self, file: FileConfig) {
        if let Some(v) = file.bind {
            self.bind = v;
        }
        if let Some(v) = file.data_dir {
            self.data_dir = v;
        }
        if let Some(v) = file.shards {
            self.shards = v;
        }
        if let Some(v) = file.queue_depth {
            self.queue_depth = v;
        }
        if let Some(v) = file.max_connections {
            self.max_connections = v;
        }
        if let Some(v) = file.connection_backlog {
            self.connection_backlog = v;
        }
    }

    /// Apply the environment layer, overriding everything set so far.
    fn apply_env(&mut self) -> Result<(), ConfigError> {
        if let Ok(raw) = std::env::var("DEV_BIND") {
            self.bind = raw.parse().map_err(|_| ConfigError::Bind(raw))?;
        } else if let Ok(raw) = std::env::var("DEV_PORT") {
            let port: u16 = raw.parse().map_err(|_| ConfigError::Bind(raw))?;
            self.bind = SocketAddr::new(self.bind.ip(), port);
        }
        if let Ok(raw) = std::env::var("DEV_DIR") {
            self.data_dir = PathBuf::from(raw);
        }
        if let Ok(raw) = std::env::var("REDUNT_SHARDS") {
            self.shards = raw.parse().map_err(|_| ConfigError::Shards(raw))?;
        }
        if let Ok(raw) = std::env::var("REDUNT_QUEUE_DEPTH") {
            self.queue_depth = raw.parse().map_err(|_| ConfigError::QueueDepth(raw))?;
        }
        self.logging =
            LoggingConfig::from_env().map_err(|e| ConfigError::Logging(e.to_string()))?;
        self.auth = AuthConfig::from_env().map_err(|e| ConfigError::Auth(e.to_string()))?;
        self.tls = TlsConfig::from_env().map_err(|e| ConfigError::Tls(e.to_string()))?;
        if let Ok(raw) = std::env::var("REDUNT_MAX_CONNECTIONS") {
            self.max_connections = raw.parse().map_err(|_| ConfigError::MaxConnections(raw))?;
        }
        if let Ok(raw) = std::env::var("REDUNT_CONNECTION_BACKLOG") {
            self.connection_backlog = raw
                .parse()
                .map_err(|_| ConfigError::ConnectionBacklog(raw))?;
        }
        Ok(())
    }

    /// Reject the invariant violations a merge could have introduced.
    fn validate(&self) -> Result<(), ConfigError> {
        if self.shards == 0 {
            return Err(ConfigError::ZeroShards);
        }
        if self.queue_depth == 0 {
            return Err(ConfigError::ZeroQueueDepth);
        }
        if self.max_connections == 0 {
            return Err(ConfigError::ZeroMaxConnections);
        }
        if self.connection_backlog == 0 {
            return Err(ConfigError::ZeroConnectionBacklog);
        }
        Ok(())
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
    /// `REDUNT_CONFIG` named a file that could not be read.
    #[error("cannot read config file {path}: {source}")]
    ConfigFile {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying IO failure.
        #[source]
        source: std::io::Error,
    },
    /// The `REDUNT_CONFIG` file was not valid for the schema — bad JSON, a wrong
    /// value type, or an unknown key.
    #[error("invalid config file {path}: {reason}")]
    ConfigFileParse {
        /// The file that could not be parsed.
        path: PathBuf,
        /// The parse error, as reported by `serde_json`.
        reason: String,
    },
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

    #[test]
    fn a_partial_file_overrides_only_the_knobs_it_names() {
        let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut cfg = ServerConfig::new(bind, "data".into(), 3, 16).unwrap();
        let file: FileConfig =
            serde_json::from_str(r#"{ "shards": 7, "max_connections": 12 }"#).unwrap();
        cfg.merge(file);
        assert_eq!(cfg.shards, 7);
        assert_eq!(cfg.max_connections, 12);
        // Untouched knobs keep their previous value.
        assert_eq!(cfg.queue_depth, 16);
        assert_eq!(cfg.data_dir, PathBuf::from("data"));
    }

    #[test]
    fn a_file_on_disk_is_read_and_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("redunt.json");
        std::fs::write(
            &path,
            r#"{ "bind": "0.0.0.0:9000", "data_dir": "/var/lib/redunt", "connection_backlog": 8 }"#,
        )
        .unwrap();
        let mut cfg = ServerConfig::defaults();
        cfg.apply_file(&path).unwrap();
        assert_eq!(cfg.bind, "0.0.0.0:9000".parse().unwrap());
        assert_eq!(cfg.data_dir, PathBuf::from("/var/lib/redunt"));
        assert_eq!(cfg.connection_backlog, 8);
        // A knob the file omits still holds its default.
        assert_eq!(cfg.shards, default_shard_count());
    }

    #[test]
    fn an_unknown_file_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("redunt.json");
        std::fs::write(&path, r#"{ "shardz": 4 }"#).unwrap();
        let mut cfg = ServerConfig::defaults();
        assert!(matches!(
            cfg.apply_file(&path),
            Err(ConfigError::ConfigFileParse { .. })
        ));
    }

    #[test]
    fn a_missing_config_file_is_reported() {
        let mut cfg = ServerConfig::defaults();
        let missing = PathBuf::from("/nonexistent/redunt-config.json");
        assert!(matches!(
            cfg.apply_file(&missing),
            Err(ConfigError::ConfigFile { .. })
        ));
    }

    #[test]
    fn a_zero_in_the_file_fails_validation() {
        let mut cfg = ServerConfig::defaults();
        cfg.merge(FileConfig {
            shards: Some(0),
            ..FileConfig::default()
        });
        assert!(matches!(cfg.validate(), Err(ConfigError::ZeroShards)));

        let mut cfg = ServerConfig::defaults();
        cfg.merge(FileConfig {
            max_connections: Some(0),
            ..FileConfig::default()
        });
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::ZeroMaxConnections)
        ));
    }
}
