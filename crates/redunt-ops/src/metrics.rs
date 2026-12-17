//! A dependency-light metrics registry with Prometheus text exposition (WS10/M10).
//!
//! ADR-008 is shard-per-core and shared-nothing, so metrics here are plain
//! atomics: counters and gauges are `AtomicU64`/`AtomicI64`, and a histogram is a
//! small fixed vector of bucket counters plus a sum and a count. Emission never
//! allocates on the hot path; [`Registry::render`] produces the **Prometheus text
//! exposition format** (`text/plain; version=0.0.4`) that a scraper reads.
//!
//! This is deliberately a *small* facade, not the `metrics` crate ecosystem: it
//! provides exactly what this system emits, keeps the dependency graph empty, and
//! lets the exposition format be asserted byte-for-byte in tests.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A monotonically increasing counter.
#[derive(Clone)]
pub struct Counter {
    inner: Arc<CounterInner>,
}

struct CounterInner {
    name: String,
    help: String,
    value: AtomicU64,
}

impl Counter {
    /// Increment by one.
    pub fn inc(&self) {
        self.inner.value.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment by `n`.
    pub fn inc_by(&self, n: u64) {
        self.inner.value.fetch_add(n, Ordering::Relaxed);
    }

    /// The current value.
    pub fn get(&self) -> u64 {
        self.inner.value.load(Ordering::Relaxed)
    }

    /// The metric name.
    pub fn name(&self) -> &str {
        &self.inner.name
    }
}

/// A value that can go up or down (a point-in-time reading).
#[derive(Clone)]
pub struct Gauge {
    inner: Arc<GaugeInner>,
}

struct GaugeInner {
    name: String,
    help: String,
    value: AtomicI64,
}

impl Gauge {
    /// Set the gauge to an absolute value.
    pub fn set(&self, value: i64) {
        self.inner.value.store(value, Ordering::Relaxed);
    }

    /// Add one.
    pub fn inc(&self) {
        self.inner.value.fetch_add(1, Ordering::Relaxed);
    }

    /// Subtract one.
    pub fn dec(&self) {
        self.inner.value.fetch_sub(1, Ordering::Relaxed);
    }

    /// The current value.
    pub fn get(&self) -> i64 {
        self.inner.value.load(Ordering::Relaxed)
    }

    /// The metric name.
    pub fn name(&self) -> &str {
        &self.inner.name
    }
}

/// A fixed-bucket histogram of unsigned observations (e.g. latency microseconds).
#[derive(Clone)]
pub struct Histogram {
    inner: Arc<HistogramInner>,
}

struct HistogramInner {
    name: String,
    help: String,
    /// Ascending bucket upper bounds (`le`).
    bounds: Vec<u64>,
    /// Per-bucket (non-cumulative) observation counts, parallel to `bounds`.
    buckets: Vec<AtomicU64>,
    /// Sum of all observed values.
    sum: AtomicU64,
    /// Total observations (the `+Inf` bucket).
    count: AtomicU64,
}

impl Histogram {
    /// Record one observation.
    pub fn observe(&self, value: u64) {
        // First bound the value is <= is its bucket; values above every bound are
        // counted only in count/sum (the implicit `+Inf` bucket).
        for (i, &bound) in self.inner.bounds.iter().enumerate() {
            if value <= bound {
                self.inner.buckets[i].fetch_add(1, Ordering::Relaxed);
                break;
            }
        }
        self.inner.count.fetch_add(1, Ordering::Relaxed);
        self.inner.sum.fetch_add(value, Ordering::Relaxed);
    }

    /// Total observations recorded.
    pub fn count(&self) -> u64 {
        self.inner.count.load(Ordering::Relaxed)
    }

    /// The sum of all observed values.
    pub fn sum(&self) -> u64 {
        self.inner.sum.load(Ordering::Relaxed)
    }

    /// The metric name.
    pub fn name(&self) -> &str {
        &self.inner.name
    }
}

/// A collection of metrics that renders to Prometheus text.
///
/// Registration happens once at construction (returns a cheap cloneable handle);
/// rendering takes a short lock to read the metric set. It is `Send + Sync`.
#[derive(Default)]
pub struct Registry {
    metrics: Mutex<Vec<Metric>>,
}

enum Metric {
    Counter(Arc<CounterInner>),
    Gauge(Arc<GaugeInner>),
    Histogram(Arc<HistogramInner>),
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a counter and return a handle to update it.
    pub fn counter(&self, name: impl Into<String>, help: impl Into<String>) -> Counter {
        let inner = Arc::new(CounterInner {
            name: name.into(),
            help: help.into(),
            value: AtomicU64::new(0),
        });
        self.push(Metric::Counter(Arc::clone(&inner)));
        Counter { inner }
    }

    /// Register a gauge and return a handle to update it.
    pub fn gauge(&self, name: impl Into<String>, help: impl Into<String>) -> Gauge {
        let inner = Arc::new(GaugeInner {
            name: name.into(),
            help: help.into(),
            value: AtomicI64::new(0),
        });
        self.push(Metric::Gauge(Arc::clone(&inner)));
        Gauge { inner }
    }

    /// Register a histogram with the given ascending bucket upper bounds.
    pub fn histogram(
        &self,
        name: impl Into<String>,
        help: impl Into<String>,
        mut bounds: Vec<u64>,
    ) -> Histogram {
        bounds.sort_unstable();
        bounds.dedup();
        let inner = Arc::new(HistogramInner {
            name: name.into(),
            help: help.into(),
            buckets: (0..bounds.len()).map(|_| AtomicU64::new(0)).collect(),
            bounds,
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
        });
        self.push(Metric::Histogram(Arc::clone(&inner)));
        Histogram { inner }
    }

    fn push(&self, metric: Metric) {
        self.metrics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(metric);
    }

    /// Render every registered metric in the Prometheus text exposition format,
    /// blocks ordered by metric name for stable output.
    pub fn render(&self) -> String {
        let guard = self
            .metrics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut blocks: Vec<(String, String)> = guard.iter().map(render_metric).collect();
        drop(guard);
        blocks.sort_by(|a, b| a.0.cmp(&b.0));
        blocks.into_iter().map(|(_, block)| block).collect()
    }
}

/// Render one metric to its `# HELP`/`# TYPE`/sample block, keyed by name.
fn render_metric(metric: &Metric) -> (String, String) {
    match metric {
        Metric::Counter(inner) => {
            let mut block = header(&inner.name, &inner.help, "counter");
            let _ = writeln!(
                block,
                "{} {}",
                inner.name,
                inner.value.load(Ordering::Relaxed)
            );
            (inner.name.clone(), block)
        }
        Metric::Gauge(inner) => {
            let mut block = header(&inner.name, &inner.help, "gauge");
            let _ = writeln!(
                block,
                "{} {}",
                inner.name,
                inner.value.load(Ordering::Relaxed)
            );
            (inner.name.clone(), block)
        }
        Metric::Histogram(inner) => {
            let mut block = header(&inner.name, &inner.help, "histogram");
            let mut cumulative = 0u64;
            for (i, &bound) in inner.bounds.iter().enumerate() {
                cumulative += inner.buckets[i].load(Ordering::Relaxed);
                let _ = writeln!(
                    block,
                    "{}_bucket{{le=\"{bound}\"}} {cumulative}",
                    inner.name
                );
            }
            let count = inner.count.load(Ordering::Relaxed);
            let _ = writeln!(block, "{}_bucket{{le=\"+Inf\"}} {count}", inner.name);
            let _ = writeln!(
                block,
                "{}_sum {}",
                inner.name,
                inner.sum.load(Ordering::Relaxed)
            );
            let _ = writeln!(block, "{}_count {count}", inner.name);
            (inner.name.clone(), block)
        }
    }
}

/// The `# HELP`/`# TYPE` preamble for a metric.
fn header(name: &str, help: &str, kind: &str) -> String {
    format!(
        "# HELP {name} {}\n# TYPE {name} {kind}\n",
        escape_help(help)
    )
}

/// Escape a `# HELP` string per the exposition format (backslash, newline).
fn escape_help(help: &str) -> String {
    help.replace('\\', "\\\\").replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_and_gauges_render() {
        let reg = Registry::new();
        let c = reg.counter("redunt_requests_total", "Requests dispatched.");
        c.inc();
        c.inc_by(4);
        assert_eq!(c.get(), 5);

        let g = reg.gauge("redunt_shards", "Configured shards.");
        g.set(8);
        g.dec();
        assert_eq!(g.get(), 7);

        let text = reg.render();
        assert!(text.contains("# TYPE redunt_requests_total counter\n"));
        assert!(text.contains("redunt_requests_total 5\n"));
        assert!(text.contains("# TYPE redunt_shards gauge\n"));
        assert!(text.contains("redunt_shards 7\n"));
    }

    #[test]
    fn histogram_buckets_are_cumulative() {
        let reg = Registry::new();
        let h = reg.histogram(
            "redunt_request_duration_microseconds",
            "Request latency.",
            vec![10, 100, 1000],
        );
        h.observe(5); // <=10
        h.observe(50); // <=100
        h.observe(500); // <=1000
        h.observe(5000); // +Inf only
        assert_eq!(h.count(), 4);
        assert_eq!(h.sum(), 5 + 50 + 500 + 5000);

        let text = reg.render();
        assert!(text.contains("redunt_request_duration_microseconds_bucket{le=\"10\"} 1\n"));
        assert!(text.contains("redunt_request_duration_microseconds_bucket{le=\"100\"} 2\n"));
        assert!(text.contains("redunt_request_duration_microseconds_bucket{le=\"1000\"} 3\n"));
        assert!(text.contains("redunt_request_duration_microseconds_bucket{le=\"+Inf\"} 4\n"));
        assert!(text.contains("redunt_request_duration_microseconds_sum 5555\n"));
        assert!(text.contains("redunt_request_duration_microseconds_count 4\n"));
    }

    #[test]
    fn histogram_bounds_are_sorted_and_deduplicated() {
        let reg = Registry::new();
        let h = reg.histogram("h", "help", vec![100, 10, 10, 1000]);
        h.observe(50);
        let text = reg.render();
        // Bounds must be emitted ascending: 10, 100, 1000, +Inf.
        let pos10 = text.find("le=\"10\"").unwrap();
        let pos100 = text.find("le=\"100\"").unwrap();
        let pos1000 = text.find("le=\"1000\"").unwrap();
        assert!(pos10 < pos100 && pos100 < pos1000);
    }

    #[test]
    fn blocks_are_ordered_by_name() {
        let reg = Registry::new();
        let _ = reg.counter("z_last", "z");
        let _ = reg.counter("a_first", "a");
        let text = reg.render();
        assert!(text.find("a_first").unwrap() < text.find("z_last").unwrap());
    }

    #[test]
    fn help_is_escaped() {
        let reg = Registry::new();
        let _ = reg.counter("m", "line1\nline2\\end");
        let text = reg.render();
        assert!(text.contains("# HELP m line1\\nline2\\\\end\n"));
    }
}
