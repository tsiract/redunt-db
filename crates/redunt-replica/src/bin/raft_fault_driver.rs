//! Test-only crash-injection driver for the **durable** Raft path (P2.1.7).
//!
//! This binary exists solely so `tests/raft_faults.rs` can terminate a *real
//! child process* at a chosen point on the durable consensus path and then
//! verify, in a fresh process, what the on-disk Raft state looks like. It drives
//! a real [`RaftGroup`] over a real [`RaftStore`](redunt_replica::RaftStore)
//! directory; it is not part of the library API and is never used by production
//! code.
//!
//! Usage:
//!
//! ```text
//! raft_fault_driver <quorum|isolated|compacted> <dir> [fault-point]
//! ```
//!
//! The scenario performs its setup (bootstrap + election) first, then — if a
//! `fault-point` is named — **arms** it immediately before the operation under
//! test, so the abort lands on the intended Raft boundary rather than during
//! startup. When the `fault-inject` feature is off, arming is a no-op and the
//! scenario runs to completion (exit 0).
//!
//! * `quorum` — a healthy RF=3 group commits `c0` then `c1`.
//! * `isolated` — two of three replicas are failed, so a proposed `c0` never
//!   reaches a quorum and stays `Pending`.
//! * `compacted` — commits `c0`/`c1`, compacts the log to the commit index, then
//!   commits `c2`.

use std::path::PathBuf;
use std::process::ExitCode;

use redunt_core::fault::{self, FaultPoint};
use redunt_partition::{NodeId, VpId};
use redunt_replica::{FailureDomain, RaftGroup};

/// The partition every scenario replicates.
const VP: VpId = VpId(7);

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("raft_fault_driver error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The RF=3 member set: nodes 1..=3, each in its own failure domain.
fn members() -> Vec<(NodeId, FailureDomain)> {
    (1..=3)
        .map(|i| (NodeId::new(i), FailureDomain::new(i as u32)))
        .collect()
}

/// Resolve a fault-point name to its [`FaultPoint`], or fail loudly.
fn fault_point(name: &str) -> Result<FaultPoint, String> {
    FaultPoint::ALL
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| format!("unknown fault point {name:?}"))
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        return Err(
            "usage: raft_fault_driver <quorum|isolated|compacted> <dir> [fault-point]".into(),
        );
    }
    let scenario = args[1].as_str();
    let dir = PathBuf::from(&args[2]);
    let point = args.get(3).map(|name| fault_point(name)).transpose()?;

    let mut g = RaftGroup::bootstrap_durable(VP, &members(), &dir)?;
    // Settle any startup work (the election's no-op entry) so that, once a fault
    // point is armed below, the next matching boundary is the one under test.
    g.tick(1)?;
    let leader = g.leader().ok_or("no leader after bootstrap")?;
    eprintln!("raft_fault_driver: bootstrapped, leader={leader:?}");

    match scenario {
        "quorum" => {
            if let Some(point) = point {
                fault::arm(point);
            }
            g.propose(b"c0")?;
            eprintln!("raft_fault_driver: committed c0");
            g.propose(b"c1")?;
            eprintln!("raft_fault_driver: committed c1");
        }
        "isolated" => {
            for id in 1..=3u64 {
                let node = NodeId::new(id);
                if node != leader {
                    g.fail(node)?;
                }
            }
            if let Some(point) = point {
                fault::arm(point);
            }
            let commit = g.propose(b"c0")?;
            eprintln!("raft_fault_driver: proposed c0 -> {commit:?}");
        }
        "compacted" => {
            g.propose(b"c0")?;
            g.propose(b"c1")?;
            let upto = g.commit_index();
            if let Some(point) = point {
                fault::arm(point);
            }
            g.compact(upto)?;
            eprintln!("raft_fault_driver: compacted to {upto}");
            g.propose(b"c2")?;
            eprintln!("raft_fault_driver: committed c2");
        }
        other => return Err(format!("unknown scenario {other:?}").into()),
    }

    // Only reached when no fault point fired.
    eprintln!("raft_fault_driver: completed without abort");
    Ok(())
}
