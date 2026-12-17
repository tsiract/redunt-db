//! ReduntDB operator CLI (WS10/M10).
//!
//! A small, dependency-light operator tool with two jobs:
//!
//! - **Talk to a running `redunt-server`** over the same length-prefixed,
//!   CRC-checked wire protocol the server speaks — liveness (`ping`), health,
//!   readiness, the Prometheus `metrics` exposition, and the operator
//!   inspection views (`placement`, `proj-lag`, `tables`). Every value printed
//!   is the server's real response; the CLI never fabricates state.
//! - **Run local backup/restore** over a data directory using
//!   [`redunt_ops`](redunt_ops) (a streaming, CRC-checked container), so an
//!   operator can snapshot or restore a stopped instance.
//!
//! The server address resolves from `--addr host:port`, else from the same
//! `DEV_BIND` / `DEV_PORT` environment the server reads, else the default.

use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;

use redunt_ops::{backup_dir, restore_dir, OpsError};
use redunt_server::config::{ConfigError, ServerConfig};
use redunt_server::protocol::{read_response, write_request, ProtocolError, Request, Response};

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
    proj-lag                   Maintained projections and their lag
    tables                     List tables

LOCAL COMMANDS:
    backup  --dir <data_dir> --out <archive>   Snapshot a data directory
    restore --archive <archive> --dir <dir>    Restore into a data directory

OPTIONS:
    --addr <host:port>   Server address (default: DEV_BIND/DEV_PORT env)";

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
}

/// Convenience result for CLI parse/execute.
pub type Result<T> = std::result::Result<T, CliError>;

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
pub fn execute(cmd: Command) -> Result<String> {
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
    }
}

/// Parse and execute `args` (excluding `argv[0]`), printing the result.
pub fn run(args: &[String]) -> Result<()> {
    let cmd = parse(args)?;
    print!("{}", execute(cmd)?);
    Ok(())
}

/// Open one connection to `addr`, send `req`, and read the single reply.
fn call(addr: SocketAddr, req: &Request) -> Result<Response> {
    let mut stream = TcpStream::connect(addr)?;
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
}
