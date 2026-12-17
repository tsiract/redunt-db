//! Test-only multi-node driver for the distributed-correctness harness (P1.6).
//!
//! This binary exists solely so `tests/distributed.rs` can boot *real node
//! processes* — each with its own wire listener and node-to-node transport — and
//! then terminate one with `SIGKILL` to inject a real crash and restart it. It
//! boots the real [`Server`]; it is not part of the library API and is never used
//! by production code.
//!
//! Usage:
//!
//! ```text
//! cluster_node <node_id> <wire_bind> <node_bind> <data_dir> [peer ...]
//! ```
//!
//! A `peer` is `id@host:port`. Once both listeners are bound the process prints a
//! single line `LISTENING <wire_addr>` to stdout (flushed) so the parent can learn
//! the ephemeral wire port, then serves until killed.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use redunt_partition::NodeId;
use redunt_server::config::{ClusterConfig, ServerConfig};
use redunt_server::runtime::Server;

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("cluster_node error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Parse a `id@host:port` peer argument.
fn parse_peer(raw: &str) -> Result<(NodeId, SocketAddr), Box<dyn std::error::Error>> {
    let (id, addr) = raw
        .split_once('@')
        .ok_or_else(|| format!("peer must be id@host:port, got {raw}"))?;
    let id: u64 = id.parse()?;
    let addr: SocketAddr = addr.parse()?;
    Ok((NodeId::new(id), addr))
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        return Err(
            "usage: cluster_node <node_id> <wire_bind> <node_bind> <data_dir> [peer ...]".into(),
        );
    }
    let node_id: u64 = args[1].parse()?;
    let wire_bind: SocketAddr = args[2].parse()?;
    let node_bind: SocketAddr = args[3].parse()?;
    let data_dir = PathBuf::from(&args[4]);
    let mut peers = Vec::new();
    for raw in &args[5..] {
        peers.push(parse_peer(raw)?);
    }

    let mut config = ServerConfig::new(wire_bind, data_dir, 4, 64)?;
    let replication_factor = peers.len() + 1;
    config.cluster = ClusterConfig {
        node_id: NodeId::new(node_id),
        node_bind: Some(node_bind),
        peers,
        replication_factor,
    };

    // `Server::bind` opens the shards, binds the node transport, and binds the
    // wire listener — so by the time it returns both ports are live.
    let server = Server::bind(&config)?;
    let wire = server.local_addr()?;
    println!("LISTENING {wire}");
    std::io::stdout().flush()?;
    server.run()?;
    Ok(())
}
