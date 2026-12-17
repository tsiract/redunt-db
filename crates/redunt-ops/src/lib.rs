//! ReduntDB operational tooling (WS10/M10).
//!
//! Makes the system operable, with **no exporter/observability dependencies**:
//!
//! - [`metrics`] — a small registry of counters, gauges, and histograms that
//!   renders the **Prometheus text exposition format** for scraping. All metric
//!   values are plain atomics (ADR-008: shard-per-core, shared-nothing), so
//!   emission is allocation-free on the hot path.
//! - [`health`] — a [`HealthReport`](health::HealthReport) evaluated from **real**
//!   process checks (never asserted), with a derived readiness status.
//! - [`backup`] — a real, streaming, CRC-checked **backup/restore** container over
//!   a data directory, verified by tests.
//! - [`inspect`] — operator renderers for **partition placement** and
//!   **projection lag**.
//!
//! ## Honesty boundary (M10)
//!
//! This crate provides the *tooling primitives* and the wire-facing surfaces the
//! single-node process (M6) exposes. It does **not** run a server, open a
//! database, or own any state: the caller supplies the real values. Cluster-wide
//! placement/lag history, retention, alerting, and dashboards are out of scope —
//! this is the emission and inspection surface, not a monitoring backend.

pub mod backup;
pub mod error;
pub mod health;
pub mod inspect;
pub mod metrics;

pub use backup::{backup_dir, restore_dir, BackupStats, RestoreStats};
pub use error::{OpsError, Result};
pub use health::{Check, HealthReport, Status};
pub use inspect::{render_placement, render_projection_lag, render_projection_lags};
pub use metrics::{Counter, Gauge, Histogram, Registry};
