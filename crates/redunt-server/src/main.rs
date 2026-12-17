//! ReduntDB single-node database process (WS6/M6) — the `redunt-server` binary.
//!
//! A thin wrapper: read configuration, open the data directory, and serve the
//! shard-per-core runtime (see [`redunt_server::runtime`]). All protocol and
//! runtime logic lives in the library so it can be tested without a process.

use std::process::ExitCode;

use redunt_server::config::ServerConfig;
use redunt_server::runtime;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[redunt-server] fatal: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = ServerConfig::from_env()?;
    std::fs::create_dir_all(&config.data_dir)?;
    runtime::serve(config)?;
    Ok(())
}
