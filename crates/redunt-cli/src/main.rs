//! ReduntDB operator CLI (WS10/M10) — the `redunt` binary.
//!
//! A thin wrapper: collect arguments and delegate to [`redunt_cli::run`]. All
//! parsing and command logic lives in the library so it can be tested without a
//! process.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match redunt_cli::run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[redunt] error: {err}");
            ExitCode::FAILURE
        }
    }
}
