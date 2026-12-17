//! ReduntDB operator CLI (WS10/M10).
//!
//! A small, dependency-light operator tool with two jobs:
//!
//! - **Talk to a running `redunt-server`** over the same length-prefixed,
//!   CRC-checked wire protocol the server speaks — liveness (`ping`), health,
//!   readiness, the Prometheus `metrics` exposition, and the operator
//!   inspection views (`placement`, `proj-lag`, `tables`, `indexes`,
//!   `projections`) plus the index/projection DDL an operator drives
//!   (`create-index`, `drop-index`, `drop-projection`). Every value printed is
//!   the server's real response; the CLI never fabricates state.
//! - **Run local backup/restore** over a data directory using
//!   [`redunt_ops`] (a streaming, CRC-checked container), so an
//!   operator can snapshot or restore a stopped instance.
//!
//! The server address resolves from `--addr host:port`, else from the same
//! `DEV_BIND` / `DEV_PORT` environment the server reads, else the default.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;

use redunt_core::schema::ColumnId;
use redunt_index::IndexKind;
use redunt_ops::{backup_dir, restore_dir, OpsError};
use redunt_server::auth;
use redunt_server::config::{ConfigError, ServerConfig};
use redunt_server::protocol::{read_response, write_request, ProtocolError, Request, Response};
use redunt_server::tls::{client_connect, ReadWrite, TlsError};

/// The CLI's help text (also printed for `--help` / no arguments).
pub const USAGE: &str = "\
redunt — ReduntDB operator CLI

USAGE:
    redunt <command> [options]

SERVER COMMANDS (talk to a running redunt-server):
    ping                       Liveness probe
    health                     Health + counters
    ready                      Readiness (real process checks)
    metrics                    Prometheus text exposition
    placement                  Table → shard placement
    tables                     List tables
    indexes    --table <t>                    List a table's secondary indexes
    create-index --table <t> --columns <ids>
                 [--kind ordered|hash] [--id <n>]  Declare a secondary index
    drop-index --table <t> --id <n>          Drop a secondary index
    projections                List maintained projections (state, rows, lag)
    proj-lag                   Maintained projections and their lag
    drop-projection --name <n> Drop a projection

LOCAL COMMANDS:
    backup  --dir <data_dir> --out <archive>   Snapshot a data directory
    restore --archive <archive> --dir <dir>    Restore into a data directory

OPTIONS:
    --addr <host:port>        Server address (default: DEV_BIND/DEV_PORT env)
    --user <name>             Username to authenticate with (or REDUNT_USER)
    --password <secret>       Password to authenticate with (or REDUNT_PASSWORD)
    --tls-ca <ca.pem>         CA certificate to verify the server with; enables
                              TLS (or REDUNT_TLS_CA)
    --columns is a comma-separated list of numeric column ids (e.g. 2,3)

When --user/--password are given (or REDUNT_USER/REDUNT_PASSWORD are set), the
CLI proves them in the wire handshake before sending any request. When --tls-ca
is given, the connection is encrypted with TLS and the server's certificate is
verified against that CA.";

/// A parsed CLI command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Liveness probe.
    Ping { addr: SocketAddr },
    /// Health + counters.
    Health { addr: SocketAddr },
    /// Readiness from real process checks.
    Ready { addr: SocketAddr },
    /// Prometheus text exposition.
    Metrics { addr: SocketAddr },
    /// Table → shard placement.
    Placement { addr: SocketAddr },
    /// Maintained projections and their lag.
    ProjectionLag { addr: SocketAddr },
    /// List tables.
    Tables { addr: SocketAddr },
    /// List a table's declared secondary indexes.
    Indexes { addr: SocketAddr, table: String },
    /// Declare a secondary index on a table (`index_id` 0 = allocate).
    CreateIndex {
        addr: SocketAddr,
        table: String,
        index_id: u64,
        kind: IndexKind,
        columns: Vec<ColumnId>,
    },
    /// Drop a secondary index.
    DropIndex {
        addr: SocketAddr,
        table: String,
        index_id: u64,
    },
    /// List every maintained projection (state, rows, lag).
    Projections { addr: SocketAddr },
    /// Drop a projection by name.
    DropProjection { addr: SocketAddr, name: String },
    /// Snapshot a data directory to an archive.
    Backup { dir: PathBuf, out: PathBuf },
    /// Restore an archive into a data directory.
    Restore { archive: PathBuf, dir: PathBuf },
    /// Print usage.
    Help,
}

/// A CLI failure.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// The command line was malformed.
    #[error("{0}")]
    Usage(String),
    /// A socket/IO failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A wire-protocol failure.
    #[error("protocol: {0}")]
    Protocol(#[from] ProtocolError),
    /// A backup/restore failure.
    #[error("ops: {0}")]
    Ops(#[from] OpsError),
    /// A server-side error response.
    #[error("server: {0}")]
    Server(String),
    /// A configuration failure resolving the default address.
    #[error("config: {0}")]
    Config(#[from] ConfigError),
    /// A TLS failure while connecting.
    #[error("tls: {0}")]
    Tls(#[from] TlsError),
}

/// Convenience result for CLI parse/execute.
pub type Result<T> = std::result::Result<T, CliError>;

/// A username/password pair the CLI proves to the server during the wire
/// handshake (P1.4c).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    /// The username.
    pub user: String,
    /// The shared secret proved (never sent) in the handshake.
    pub password: String,
}

/// How a server command connects: the optional credentials to authenticate with
/// and the optional CA certificate to verify the server with over TLS.
///
/// The [`Default`] (anonymous, plaintext) connects to servers that neither
/// require authentication nor use TLS, which keeps the existing operator
/// workflow unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    credentials: Option<Credentials>,
    tls_ca: Option<PathBuf>,
}

impl Context {
    /// Connect anonymously over plaintext (no handshake, no TLS).
    pub fn anonymous() -> Self {
        Context {
            credentials: None,
            tls_ca: None,
        }
    }

    /// Authenticate as `user` with `password` in the handshake.
    pub fn credentials(user: impl Into<String>, password: impl Into<String>) -> Self {
        Context {
            credentials: Some(Credentials {
                user: user.into(),
                password: password.into(),
            }),
            tls_ca: None,
        }
    }

    /// Verify the server against the CA certificate at `ca`, enabling TLS.
    pub fn with_tls_ca(mut self, ca: impl Into<PathBuf>) -> Self {
        self.tls_ca = Some(ca.into());
        self
    }

    /// Resolve credentials from `--user`/`--password`, falling back to
    /// `REDUNT_USER`/`REDUNT_PASSWORD`, and the CA from `--tls-ca`, falling back
    /// to `REDUNT_TLS_CA`. User and password must be supplied together or not at
    /// all; supplying only one is a usage error.
    pub fn from_args(args: &[String]) -> Result<Self> {
        let user = optional_flag(args, "--user")?.or_else(|| std::env::var("REDUNT_USER").ok());
        let password =
            optional_flag(args, "--password")?.or_else(|| std::env::var("REDUNT_PASSWORD").ok());
        let credentials = match (user, password) {
            (None, None) => None,
            (Some(user), Some(password)) => Some(Credentials { user, password }),
            _ => {
                return Err(CliError::Usage(
                    "--user and --password must be supplied together (or set REDUNT_USER/REDUNT_PASSWORD)"
                        .into(),
                ));
            }
        };
        let tls_ca = optional_flag(args, "--tls-ca")?
            .or_else(|| std::env::var("REDUNT_TLS_CA").ok())
            .map(PathBuf::from);
        Ok(Context {
            credentials,
            tls_ca,
        })
    }
}

/// Parse arguments (excluding `argv[0]`) into a [`Command`].
pub fn parse(args: &[String]) -> Result<Command> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Ok(Command::Help);
    };
    match sub {
        "--help" | "-h" | "help" => Ok(Command::Help),
        "ping" => Ok(Command::Ping {
            addr: resolve_addr(args)?,
        }),
        "health" => Ok(Command::Health {
            addr: resolve_addr(args)?,
        }),
        "ready" => Ok(Command::Ready {
            addr: resolve_addr(args)?,
        }),
        "metrics" => Ok(Command::Metrics {
            addr: resolve_addr(args)?,
        }),
        "placement" => Ok(Command::Placement {
            addr: resolve_addr(args)?,
        }),
        "proj-lag" => Ok(Command::ProjectionLag {
            addr: resolve_addr(args)?,
        }),
        "tables" => Ok(Command::Tables {
            addr: resolve_addr(args)?,
        }),
        "indexes" => Ok(Command::Indexes {
            addr: resolve_addr(args)?,
            table: required_flag(args, "--table")?,
        }),
        "create-index" => Ok(Command::CreateIndex {
            addr: resolve_addr(args)?,
            table: required_flag(args, "--table")?,
            index_id: match optional_flag(args, "--id")? {
                Some(raw) => raw
                    .parse()
                    .map_err(|_| CliError::Usage(format!("invalid --id: {raw}")))?,
                None => 0,
            },
            kind: parse_index_kind(optional_flag(args, "--kind")?)?,
            columns: parse_columns(&required_flag(args, "--columns")?)?,
        }),
        "drop-index" => Ok(Command::DropIndex {
            addr: resolve_addr(args)?,
            table: required_flag(args, "--table")?,
            index_id: required_flag(args, "--id")?
                .parse()
                .map_err(|_| CliError::Usage("--id must be a numeric index id".into()))?,
        }),
        "projections" => Ok(Command::Projections {
            addr: resolve_addr(args)?,
        }),
        "drop-projection" => Ok(Command::DropProjection {
            addr: resolve_addr(args)?,
            name: required_flag(args, "--name")?,
        }),
        "backup" => Ok(Command::Backup {
            dir: required_flag(args, "--dir")?.into(),
            out: required_flag(args, "--out")?.into(),
        }),
        "restore" => Ok(Command::Restore {
            archive: required_flag(args, "--archive")?.into(),
            dir: required_flag(args, "--dir")?.into(),
        }),
        other => Err(CliError::Usage(format!("unknown command: {other}"))),
    }
}

/// Execute a parsed command and return the text to print.
///
/// Connects anonymously; use [`execute_with`] to authenticate.
pub fn execute(cmd: Command) -> Result<String> {
    execute_with(cmd, &Context::anonymous())
}

/// Execute a parsed command, connecting with the given [`Context`] (which may
/// carry credentials for the wire handshake).
pub fn execute_with(cmd: Command, ctx: &Context) -> Result<String> {
    // Every server command connects with the same context; binding it once here
    // keeps each arm's `call(addr, &req)` identical to the anonymous path.
    let call = |addr: SocketAddr, req: &Request| call_server(addr, req, ctx);
    match cmd {
        Command::Help => Ok(format!("{USAGE}\n")),
        Command::Backup { dir, out } => {
            let stats = backup_dir(&dir, &out)?;
            Ok(format!(
                "backed up {} file(s), {} byte(s) -> {}\n",
                stats.files,
                stats.bytes,
                out.display()
            ))
        }
        Command::Restore { archive, dir } => {
            let stats = restore_dir(&archive, &dir)?;
            Ok(format!(
                "restored {} file(s), {} byte(s) into {}\n",
                stats.files,
                stats.bytes,
                dir.display()
            ))
        }
        Command::Ping { addr } => match call(addr, &Request::Ping)? {
            Response::Pong => Ok("pong\n".to_string()),
            other => Err(unexpected(other)),
        },
        Command::Health { addr } => match call(addr, &Request::Health)? {
            Response::Health(h) => Ok(format!(
                "status: {}\nshards: {}\nuptime_ms: {}\ncommits: {}\n",
                h.status, h.shards, h.uptime_ms, h.commits
            )),
            other => Err(unexpected(other)),
        },
        Command::Ready { addr } => match call(addr, &Request::Ready)? {
            Response::Ready(ready) => Ok(format!("ready: {ready}\n")),
            other => Err(unexpected(other)),
        },
        Command::Metrics { addr } => match call(addr, &Request::Metrics)? {
            Response::Metrics(text) => Ok(text),
            other => Err(unexpected(other)),
        },
        Command::Placement { addr } => match call(addr, &Request::Placement)? {
            Response::Placement(text) => Ok(text),
            other => Err(unexpected(other)),
        },
        Command::ProjectionLag { addr } => match call(addr, &Request::ProjectionLag)? {
            Response::ProjectionLag(lags) => {
                if lags.is_empty() {
                    return Ok("no maintained projections\n".to_string());
                }
                let mut out = String::new();
                for lag in lags {
                    let current = lag.pending_changes == 0 && lag.failed_update_count == 0;
                    out.push_str(&format!(
                        "projection {}:\n  current: {}\n  pending_changes: {}\n  failed_update_count: {}\n",
                        lag.name, current, lag.pending_changes, lag.failed_update_count
                    ));
                }
                Ok(out)
            }
            other => Err(unexpected(other)),
        },
        Command::Tables { addr } => match call(addr, &Request::ListTables)? {
            Response::Tables(names) => {
                let mut out = String::new();
                for name in names {
                    out.push_str(&name);
                    out.push('\n');
                }
                Ok(out)
            }
            other => Err(unexpected(other)),
        },
        Command::Indexes { addr, table } => match call(addr, &Request::ListIndexes { table })? {
            Response::Indexes(indexes) => {
                if indexes.is_empty() {
                    return Ok("no indexes\n".to_string());
                }
                let mut out = String::new();
                for ix in indexes {
                    let cols = ix
                        .columns
                        .iter()
                        .map(|c| c.0.to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    out.push_str(&format!(
                        "index {} {} ({cols})\n",
                        ix.index_id,
                        index_kind_str(ix.kind)
                    ));
                }
                Ok(out)
            }
            other => Err(unexpected(other)),
        },
        Command::CreateIndex {
            addr,
            table,
            index_id,
            kind,
            columns,
        } => match call(
            addr,
            &Request::CreateIndex {
                table,
                index_id,
                kind,
                columns,
            },
        )? {
            Response::IndexCreated { index_id } => Ok(format!("created index {index_id}\n")),
            other => Err(unexpected(other)),
        },
        Command::DropIndex {
            addr,
            table,
            index_id,
        } => match call(addr, &Request::DropIndex { table, index_id })? {
            Response::IndexDropped { dropped } => Ok(format!("dropped: {dropped}\n")),
            other => Err(unexpected(other)),
        },
        Command::Projections { addr } => match call(addr, &Request::ListProjections)? {
            Response::Projections(projections) => {
                if projections.is_empty() {
                    return Ok("no maintained projections\n".to_string());
                }
                let mut out = String::new();
                for p in projections {
                    out.push_str(&format!(
                        "projection {} {}: state={} rows={} pending_changes={} failed_update_count={}\n",
                        p.id, p.name, p.state, p.rows, p.pending_changes, p.failed_update_count
                    ));
                }
                Ok(out)
            }
            other => Err(unexpected(other)),
        },
        Command::DropProjection { addr, name } => {
            match call(addr, &Request::DropProjection { name })? {
                Response::ProjectionDropped { dropped } => Ok(format!("dropped: {dropped}\n")),
                other => Err(unexpected(other)),
            }
        }
    }
}

/// Parse and execute `args` (excluding `argv[0]`), printing the result.
pub fn run(args: &[String]) -> Result<()> {
    let cmd = parse(args)?;
    let ctx = Context::from_args(args)?;
    print!("{}", execute_with(cmd, &ctx)?);
    Ok(())
}

/// Open one connection to `addr`, authenticate if the context carries
/// credentials, send `req`, and read the single reply.
fn call_server(addr: SocketAddr, req: &Request, ctx: &Context) -> Result<Response> {
    let mut stream = connect(addr, ctx)?;
    authenticate_client(&mut stream, ctx)?;
    write_request(&mut stream, req)?;
    let resp = read_response(&mut stream)?
        .ok_or_else(|| CliError::Server("server closed the connection".into()))?;
    match resp {
        Response::Error { code, message } => {
            Err(CliError::Server(format!("code {code}: {message}")))
        }
        other => Ok(other),
    }
}

/// Open the transport to `addr`: a TLS stream when the context names a CA,
/// otherwise a plaintext `TcpStream`.
fn connect(addr: SocketAddr, ctx: &Context) -> Result<Box<dyn ReadWrite>> {
    if let Some(ca) = &ctx.tls_ca {
        return Ok(client_connect(addr, ca)?);
    }
    let stream: Box<dyn ReadWrite> = Box::new(TcpStream::connect(addr)?);
    Ok(stream)
}

/// Run the wire authentication handshake when credentials are configured.
///
/// The client opens the handshake with `AuthStart`; a server that requires
/// authentication answers with a challenge nonce, which we prove with
/// `HMAC-SHA256(password, nonce)`. A server that does not require authentication
/// answers `AuthOk` immediately, so the same client works against both. Generic
/// over the transport so the handshake runs over plaintext or TLS alike.
fn authenticate_client<S: Read + Write>(stream: &mut S, ctx: &Context) -> Result<()> {
    let Some(creds) = &ctx.credentials else {
        return Ok(());
    };
    write_request(stream, &Request::AuthStart)?;
    match read_response(stream)? {
        Some(Response::AuthOk) => Ok(()),
        Some(Response::AuthChallenge { nonce }) => {
            let proof = auth::proof(creds.password.as_bytes(), &nonce).to_vec();
            write_request(
                stream,
                &Request::Authenticate {
                    user: creds.user.clone(),
                    proof,
                },
            )?;
            match read_response(stream)? {
                Some(Response::AuthOk) => Ok(()),
                Some(Response::Error { code, message }) => Err(CliError::Server(format!(
                    "authentication failed (code {code}): {message}"
                ))),
                other => Err(CliError::Server(format!(
                    "unexpected response to authentication: {other:?}"
                ))),
            }
        }
        Some(Response::Error { code, message }) => Err(CliError::Server(format!(
            "authentication failed (code {code}): {message}"
        ))),
        other => Err(CliError::Server(format!(
            "unexpected response to authentication: {other:?}"
        ))),
    }
}

/// A reply that did not match the request (a protocol bug, reported not guessed).
fn unexpected(resp: Response) -> CliError {
    CliError::Server(format!("unexpected response: {resp:?}"))
}

/// Resolve the server address: `--addr`, else the server's env/default.
fn resolve_addr(args: &[String]) -> Result<SocketAddr> {
    match optional_flag(args, "--addr")? {
        Some(raw) => raw
            .parse()
            .map_err(|_| CliError::Usage(format!("invalid --addr: {raw}"))),
        None => Ok(ServerConfig::from_env()?.bind),
    }
}

/// The value following `name`, or `None` when the flag is absent.
fn optional_flag(args: &[String], name: &str) -> Result<Option<String>> {
    for (i, arg) in args.iter().enumerate() {
        if arg == name {
            return match args.get(i + 1) {
                Some(value) => Ok(Some(value.clone())),
                None => Err(CliError::Usage(format!("{name} requires a value"))),
            };
        }
    }
    Ok(None)
}

/// The value following a required flag.
fn required_flag(args: &[String], name: &str) -> Result<String> {
    optional_flag(args, name)?.ok_or_else(|| CliError::Usage(format!("missing {name}")))
}

/// Parse the optional `--kind` flag into an [`IndexKind`] (default: ordered).
fn parse_index_kind(raw: Option<String>) -> Result<IndexKind> {
    match raw.as_deref() {
        None | Some("ordered") => Ok(IndexKind::Ordered),
        Some("hash") => Ok(IndexKind::Hash),
        Some(other) => Err(CliError::Usage(format!(
            "unknown --kind {other:?} (expected ordered or hash)"
        ))),
    }
}

/// Parse a comma-separated list of numeric column ids (e.g. `2,3`).
fn parse_columns(raw: &str) -> Result<Vec<ColumnId>> {
    let mut columns = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let id = part
            .parse()
            .map_err(|_| CliError::Usage(format!("invalid column id: {part}")))?;
        columns.push(ColumnId(id));
    }
    if columns.is_empty() {
        return Err(CliError::Usage("--columns names no columns".into()));
    }
    Ok(columns)
}

/// The lowercase wire name of an [`IndexKind`].
fn index_kind_str(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::Hash => "hash",
        IndexKind::Ordered => "ordered",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_backup_and_restore() {
        assert_eq!(
            parse(&[
                "backup".into(),
                "--dir".into(),
                "d".into(),
                "--out".into(),
                "a.bak".into(),
            ])
            .unwrap(),
            Command::Backup {
                dir: "d".into(),
                out: "a.bak".into(),
            }
        );
        assert!(matches!(
            parse(&["restore".into()]).unwrap_err(),
            CliError::Usage(_)
        ));
    }

    #[test]
    fn parses_addr_override() {
        let cmd = parse(&["ping".into(), "--addr".into(), "127.0.0.1:9".into()]).unwrap();
        assert_eq!(
            cmd,
            Command::Ping {
                addr: "127.0.0.1:9".parse().unwrap(),
            }
        );
    }

    #[test]
    fn unknown_command_is_a_usage_error() {
        assert!(matches!(
            parse(&["frobnicate".into()]).unwrap_err(),
            CliError::Usage(_)
        ));
        assert_eq!(parse(&[]).unwrap(), Command::Help);
    }

    #[test]
    fn parses_index_and_projection_commands() {
        let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
        assert_eq!(
            parse(&[
                "create-index".into(),
                "--table".into(),
                "users".into(),
                "--columns".into(),
                "2,3".into(),
                "--kind".into(),
                "hash".into(),
                "--addr".into(),
                "127.0.0.1:9".into(),
            ])
            .unwrap(),
            Command::CreateIndex {
                addr,
                table: "users".into(),
                index_id: 0,
                kind: IndexKind::Hash,
                columns: vec![ColumnId(2), ColumnId(3)],
            }
        );
        // Default kind is ordered; `--id` is honored.
        assert_eq!(
            parse(&[
                "create-index".into(),
                "--table".into(),
                "t".into(),
                "--columns".into(),
                "7".into(),
                "--id".into(),
                "4".into(),
                "--addr".into(),
                "127.0.0.1:9".into(),
            ])
            .unwrap(),
            Command::CreateIndex {
                addr,
                table: "t".into(),
                index_id: 4,
                kind: IndexKind::Ordered,
                columns: vec![ColumnId(7)],
            }
        );
        assert_eq!(
            parse(&[
                "indexes".into(),
                "--table".into(),
                "t".into(),
                "--addr".into(),
                "127.0.0.1:9".into()
            ])
            .unwrap(),
            Command::Indexes {
                addr,
                table: "t".into()
            }
        );
        assert_eq!(
            parse(&[
                "drop-index".into(),
                "--table".into(),
                "t".into(),
                "--id".into(),
                "1".into(),
                "--addr".into(),
                "127.0.0.1:9".into()
            ])
            .unwrap(),
            Command::DropIndex {
                addr,
                table: "t".into(),
                index_id: 1
            }
        );
        assert_eq!(
            parse(&["projections".into(), "--addr".into(), "127.0.0.1:9".into()]).unwrap(),
            Command::Projections { addr }
        );
        assert_eq!(
            parse(&[
                "drop-projection".into(),
                "--name".into(),
                "p".into(),
                "--addr".into(),
                "127.0.0.1:9".into()
            ])
            .unwrap(),
            Command::DropProjection {
                addr,
                name: "p".into()
            }
        );
    }

    #[test]
    fn index_flag_validation_rejects_bad_input() {
        assert!(matches!(
            parse(&["create-index".into(), "--table".into(), "t".into()]).unwrap_err(),
            CliError::Usage(_)
        ));
        assert!(matches!(
            parse(&[
                "create-index".into(),
                "--table".into(),
                "t".into(),
                "--columns".into(),
                "2".into(),
                "--kind".into(),
                "btree".into(),
            ])
            .unwrap_err(),
            CliError::Usage(_)
        ));
        assert!(matches!(
            parse(&[
                "create-index".into(),
                "--table".into(),
                "t".into(),
                "--columns".into(),
                "x".into(),
            ])
            .unwrap_err(),
            CliError::Usage(_)
        ));
    }
}
