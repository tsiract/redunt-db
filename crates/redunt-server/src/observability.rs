//! Process observability (WS10/M10).
//!
//! The runtime's metrics + health surface, built on [`redunt_ops`]. Every value
//! here is a real reading from this process:
//!
//! - **Request/traffic metrics** (§12 dimensions that are runtime-observable):
//!   requests, writes, errors, commits, records inserted, and a request-latency
//!   histogram — updated on the dispatch path with plain atomics.
//! - **Recovery metrics** (`recovery.md` §8): what WAL replay actually did at
//!   boot (transactions redone/discarded, records replayed, truncated bytes) and
//!   the wall-clock recovery time. Only the §8 quantities this process measures
//!   are emitted; nothing is invented.
//! - **Health/readiness**: evaluated from real checks (shard count, data-dir
//!   writability) — never asserted.
//!
//! Cluster-wide placement/projection metrics and percentile reports (§12) are
//! produced by the benchmark harness and the CLI's inspection commands, not here.

use std::time::Duration;

use redunt_ops::health::{Check, HealthReport};
use redunt_ops::metrics::{Counter, Gauge, Histogram, Registry};
use redunt_tx::RecoveryReport;

use crate::pool::PoolMetrics;

/// Prometheus histogram buckets for request latency, in microseconds.
const LATENCY_BUCKETS_US: &[u64] = &[
    50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000,
    1_000_000,
];

/// The process's metrics registry and handles to its hot-path counters.
pub struct Observability {
    registry: Registry,
    requests_total: Counter,
    writes_total: Counter,
    errors_total: Counter,
    commits_total: Counter,
    records_inserted_total: Counter,
    uptime_seconds: Gauge,
    request_duration_micros: Histogram,
}

impl Observability {
    /// Build the metric set for a process with `shards` shards, seeding the
    /// recovery metrics from what WAL replay actually did at boot.
    pub fn new(shards: usize, recovery: &RecoveryReport, recovery_elapsed: Duration) -> Self {
        let registry = Registry::new();

        let requests_total = registry.counter(
            "redunt_requests_total",
            "Requests dispatched by the runtime.",
        );
        let writes_total = registry.counter("redunt_writes_total", "Mutating requests dispatched.");
        let errors_total =
            registry.counter("redunt_errors_total", "Requests that returned an error.");
        let commits_total =
            registry.counter("redunt_commits_total", "Mutating requests that committed.");
        let records_inserted_total = registry.counter(
            "redunt_records_inserted_total",
            "Records inserted across all tables.",
        );
        let uptime_seconds = registry.gauge(
            "redunt_uptime_seconds",
            "Seconds since the process started serving.",
        );
        let shards_gauge = registry.gauge("redunt_shards", "Configured shard count.");
        shards_gauge.set(shards as i64);
        let recovery_duration_ms = registry.gauge(
            "redunt_recovery_duration_milliseconds",
            "Wall-clock milliseconds spent replaying WALs at boot.",
        );
        recovery_duration_ms.set(recovery_elapsed.as_millis() as i64);

        // §8 recovery counters, fixed at boot from the real replay outcome.
        registry
            .counter(
                "redunt_recovery_tx_redone_total",
                "Committed transactions re-applied during recovery.",
            )
            .inc_by(recovery.committed_txs);
        registry
            .counter(
                "redunt_recovery_tx_discarded_total",
                "Uncommitted/aborted transactions discarded during recovery.",
            )
            .inc_by(recovery.discarded_txs);
        registry
            .counter(
                "redunt_recovery_records_replayed_total",
                "Record versions re-applied during recovery.",
            )
            .inc_by(recovery.replayed_records);
        registry
            .counter(
                "redunt_recovery_truncated_bytes_total",
                "Bytes discarded from the WAL tail as a torn frame.",
            )
            .inc_by(recovery.truncated_bytes);
        registry
            .counter(
                "redunt_recovery_wal_bytes_replayed_total",
                "WAL bytes replayed from the last checkpoint during recovery.",
            )
            .inc_by(recovery.wal_bytes_replayed);
        registry
            .counter(
                "redunt_recovery_frames_replayed_total",
                "Redo frames replayed at or after the last checkpoint.",
            )
            .inc_by(recovery.frames_replayed);
        registry
            .gauge(
                "redunt_recovery_checkpoint_lsn",
                "Log offset redo replay started from at boot.",
            )
            .set(recovery.checkpoint_lsn as i64);

        let request_duration_micros = registry.histogram(
            "redunt_request_duration_microseconds",
            "Request latency in microseconds.",
            LATENCY_BUCKETS_US.to_vec(),
        );

        Observability {
            registry,
            requests_total,
            writes_total,
            errors_total,
            commits_total,
            records_inserted_total,
            uptime_seconds,
            request_duration_micros,
        }
    }

    /// Record one dispatched request.
    pub fn record_request(&self, is_write: bool, is_error: bool, latency: Duration) {
        self.requests_total.inc();
        if is_write {
            self.writes_total.inc();
        }
        if is_error {
            self.errors_total.inc();
        }
        self.request_duration_micros
            .observe(latency.as_micros() as u64);
    }

    /// Record a committed mutating request.
    pub fn record_commit(&self) {
        self.commits_total.inc();
    }

    /// Record `n` inserted records.
    pub fn record_inserted(&self, n: u64) {
        self.records_inserted_total.inc_by(n);
    }

    /// The number of committed mutating requests (the health `commits` counter).
    pub fn commits(&self) -> u64 {
        self.commits_total.get()
    }

    /// Publish the current uptime.
    pub fn set_uptime(&self, uptime: Duration) {
        self.uptime_seconds.set(uptime.as_secs() as i64);
    }

    /// Render every metric in the Prometheus text exposition format.
    pub fn render(&self) -> String {
        self.registry.render()
    }

    /// Register the connection pool's metrics (P1.4e) in this registry and return
    /// the handles the pool updates. `max_connections` is the fixed pool cap.
    pub fn register_connection_pool(&self, max_connections: usize) -> PoolMetrics {
        PoolMetrics::register(&self.registry, max_connections)
    }

    /// Evaluate readiness from real checks: the process is ready only when it has
    /// shards and its data directory is writable.
    pub fn readiness(
        &self,
        shards: usize,
        data_dir_ok: bool,
        data_dir_detail: &str,
    ) -> HealthReport {
        HealthReport::from_checks(vec![
            Check::new("shards", shards > 0, format!("{shards} shard thread(s)")),
            Check::new("data_dir", data_dir_ok, data_dir_detail),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_render_and_count() {
        let recovery = RecoveryReport {
            committed_txs: 3,
            discarded_txs: 1,
            replayed_records: 20,
            truncated_bytes: 8,
            wal_bytes_replayed: 4096,
            frames_replayed: 12,
            checkpoint_lsn: 512,
            ..Default::default()
        };
        let obs = Observability::new(4, &recovery, Duration::from_millis(12));
        obs.record_request(true, false, Duration::from_micros(80));
        obs.record_request(false, true, Duration::from_micros(5000));
        obs.record_commit();
        obs.record_inserted(2);
        obs.set_uptime(Duration::from_secs(7));

        let text = obs.render();
        assert!(text.contains("redunt_requests_total 2\n"));
        assert!(text.contains("redunt_writes_total 1\n"));
        assert!(text.contains("redunt_errors_total 1\n"));
        assert!(text.contains("redunt_commits_total 1\n"));
        assert!(text.contains("redunt_records_inserted_total 2\n"));
        assert!(text.contains("redunt_shards 4\n"));
        assert!(text.contains("redunt_uptime_seconds 7\n"));
        assert!(text.contains("redunt_recovery_tx_redone_total 3\n"));
        assert!(text.contains("redunt_recovery_tx_discarded_total 1\n"));
        assert!(text.contains("redunt_recovery_records_replayed_total 20\n"));
        assert!(text.contains("redunt_recovery_truncated_bytes_total 8\n"));
        assert!(text.contains("redunt_recovery_wal_bytes_replayed_total 4096\n"));
        assert!(text.contains("redunt_recovery_frames_replayed_total 12\n"));
        assert!(text.contains("redunt_recovery_checkpoint_lsn 512\n"));
        assert!(text.contains("redunt_recovery_duration_milliseconds 12\n"));
        assert!(text.contains("redunt_request_duration_microseconds_count 2\n"));
    }

    #[test]
    fn readiness_reflects_checks() {
        let obs = Observability::new(1, &RecoveryReport::default(), Duration::ZERO);
        assert!(obs.readiness(1, true, "writable").is_ready());
        assert!(!obs.readiness(1, false, "read-only").is_ready());
        assert!(!obs.readiness(0, true, "writable").is_ready());
    }
}
