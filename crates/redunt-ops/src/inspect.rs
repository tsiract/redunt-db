//! Operator inspection renderers (WS10/M10).
//!
//! These turn the internal models an operator cares about into a stable,
//! human-readable summary: **partition placement** (who owns which virtual
//! partitions, and each VP's replica set) and **projection lag** (how far a
//! maintained projection trails its source, and whether it is current). They
//! render real values — they never invent state.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use redunt_partition::{NodeId, PartitionMap, VpId};
use redunt_projection::LagMetadata;

/// Per-owner aggregate: VP count, the contiguous VP ranges it holds, and the
/// replica set in force.
type OwnerAggregate = (u64, Vec<(u32, u32)>, Vec<NodeId>);

/// Render a partition map as per-node VP counts, contiguous VP ranges, and the
/// replica set in force (from each owner's first VP).
pub fn render_placement(map: &PartitionMap) -> String {
    let vp_count = map.vp_count();

    // Collapse runs of consecutive VPs owned by the same node.
    let mut runs: Vec<(NodeId, u32, u32)> = Vec::new();
    let mut start = 0u32;
    while start < vp_count {
        let owner = map.owner(VpId::new(start));
        let mut end = start;
        while end + 1 < vp_count && map.owner(VpId::new(end + 1)) == owner {
            end += 1;
        }
        runs.push((owner, start, end));
        start = end + 1;
    }

    // Aggregate per owner: VP count, its ranges, and the replica set it holds.
    let mut owners: BTreeMap<NodeId, OwnerAggregate> = BTreeMap::new();
    for (owner, run_start, run_end) in &runs {
        let entry = owners.entry(*owner).or_insert_with(|| {
            let replicas = map
                .entry(VpId::new(*run_start))
                .map(|e| e.replicas.clone())
                .unwrap_or_default();
            (0, Vec::new(), replicas)
        });
        entry.0 += u64::from(run_end - run_start + 1);
        entry.1.push((*run_start, *run_end));
    }

    let mut out = String::new();
    let _ = writeln!(out, "topology_epoch: {}", map.topology_epoch());
    let _ = writeln!(out, "vp_count: {vp_count}");
    let _ = writeln!(out, "owners: {}", owners.len());
    for (owner, (count, ranges, replicas)) in owners {
        let ranges = ranges
            .iter()
            .map(|(s, e)| {
                if s == e {
                    s.to_string()
                } else {
                    format!("{s}-{e}")
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        let replicas = replicas
            .iter()
            .map(NodeId::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(
            out,
            "{owner}: vps={count} ranges={ranges} replicas=[{replicas}]"
        );
    }
    out
}

/// Render one projection's lag and whether it is current (no pending or failed
/// updates). The engine must never report a stale projection as current, so this
/// derived flag is the operator's source of truth.
pub fn render_projection_lag(name: &str, lag: &LagMetadata) -> String {
    let current = lag.pending_changes == 0 && lag.failed_update_count == 0;
    let mut out = String::new();
    let _ = writeln!(out, "projection {name}:");
    let _ = writeln!(out, "  current: {current}");
    let _ = writeln!(
        out,
        "  last_applied_source_commit: {}",
        lag.last_applied_source_commit
    );
    let _ = writeln!(out, "  pending_changes: {}", lag.pending_changes);
    let _ = writeln!(out, "  failed_update_count: {}", lag.failed_update_count);
    let _ = writeln!(
        out,
        "  last_successful_sync_micros: {}",
        lag.last_successful_sync_micros
    );
    out
}

/// Render every maintained projection's lag, or a clear "none" line.
pub fn render_projection_lags(lags: &[(String, LagMetadata)]) -> String {
    if lags.is_empty() {
        return "no maintained projections\n".to_string();
    }
    let mut out = String::new();
    for (name, lag) in lags {
        out.push_str(&render_projection_lag(name, lag));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_partition::{NodeId, PartitionMap};

    fn nodes(n: u64) -> Vec<NodeId> {
        (0..n).map(NodeId::new).collect()
    }

    #[test]
    fn placement_summarizes_every_vp() {
        let map = PartitionMap::build(&nodes(4), 16, 3, 7).unwrap();
        let text = render_placement(&map);
        assert!(text.contains("vp_count: 16"));
        assert!(text.contains("topology_epoch:"));
        // Every owner's VP counts must sum to vp_count.
        let total: u64 = text
            .lines()
            .filter_map(|l| l.split("vps=").nth(1))
            .filter_map(|s| s.split_whitespace().next())
            .filter_map(|s| s.parse::<u64>().ok())
            .sum();
        assert_eq!(total, 16);
    }

    #[test]
    fn lag_reports_current_only_when_caught_up() {
        let caught_up = LagMetadata::default();
        assert!(render_projection_lag("p", &caught_up).contains("current: true"));

        let behind = LagMetadata {
            pending_changes: 5,
            ..Default::default()
        };
        assert!(render_projection_lag("p", &behind).contains("current: false"));

        let failed = LagMetadata {
            failed_update_count: 1,
            ..Default::default()
        };
        assert!(render_projection_lag("p", &failed).contains("current: false"));
    }

    #[test]
    fn empty_lag_list_is_explicit() {
        assert_eq!(render_projection_lags(&[]), "no maintained projections\n");
    }
}
