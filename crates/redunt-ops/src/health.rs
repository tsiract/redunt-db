//! Health and readiness (WS10/M10).
//!
//! A [`HealthReport`] is the outcome of evaluating a set of [`Check`]s against
//! **real** process state (did every shard thread start? is the data directory
//! writable?). It is never asserted: an operator (or a probe) sees the per-check
//! detail. The overall status is `Ok` only when every check passed.

use std::fmt;

/// Overall health/readiness status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Every check passed; the process is serving.
    Ok,
    /// At least one check failed; the process is up but not fully ready.
    Degraded,
}

impl Status {
    /// The stable lowercase label (`"ok"` / `"degraded"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Degraded => "degraded",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One readiness check and its outcome, for an operator to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// What was checked (e.g. `"data_dir"`).
    pub name: String,
    /// Whether the check passed.
    pub ok: bool,
    /// A short human-readable explanation of the state.
    pub detail: String,
}

impl Check {
    /// Build a check.
    pub fn new(name: impl Into<String>, ok: bool, detail: impl Into<String>) -> Self {
        Check {
            name: name.into(),
            ok,
            detail: detail.into(),
        }
    }
}

/// The evaluated readiness of the process: its individual checks plus the
/// derived overall status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthReport {
    checks: Vec<Check>,
}

impl HealthReport {
    /// Evaluate a report from a set of checks (all must pass for `Ok`).
    pub fn from_checks(checks: Vec<Check>) -> Self {
        HealthReport { checks }
    }

    /// The overall status derived from the checks (`Ok` iff all pass).
    pub fn status(&self) -> Status {
        if self.checks.iter().all(|c| c.ok) {
            Status::Ok
        } else {
            Status::Degraded
        }
    }

    /// Whether the process is ready to serve (== status is [`Status::Ok`]).
    pub fn is_ready(&self) -> bool {
        self.status() == Status::Ok
    }

    /// The individual checks.
    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    /// Render a short, stable multi-line summary for a CLI or a log line.
    pub fn render(&self) -> String {
        let mut out = format!("status: {}\n", self.status());
        for check in &self.checks {
            let mark = if check.ok { "ok" } else { "FAIL" };
            out.push_str(&format!(
                "check {}: {} ({})\n",
                check.name, mark, check.detail
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pass_is_ok_and_ready() {
        let report = HealthReport::from_checks(vec![
            Check::new("shards", true, "4 shard threads"),
            Check::new("data_dir", true, "writable"),
        ]);
        assert_eq!(report.status(), Status::Ok);
        assert!(report.is_ready());
        assert!(report.render().contains("status: ok"));
    }

    #[test]
    fn one_failure_degrades_and_is_not_ready() {
        let report = HealthReport::from_checks(vec![
            Check::new("shards", true, "4 shard threads"),
            Check::new("data_dir", false, "read-only"),
        ]);
        assert_eq!(report.status(), Status::Degraded);
        assert!(!report.is_ready());
        assert!(report.render().contains("check data_dir: FAIL (read-only)"));
    }

    #[test]
    fn no_checks_is_trivially_ok() {
        let report = HealthReport::from_checks(vec![]);
        assert_eq!(report.status(), Status::Ok);
        assert!(report.is_ready());
    }
}
