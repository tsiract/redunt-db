//! A bounded connection pool (P1.4e).
//!
//! Before P1.4e the accept loop spawned **one detached thread per connection**,
//! so a burst of clients spawned an unbounded number of threads. This module
//! replaces that with a bounded pool that respects ADR-008's "a bounded channel,
//! not an unbounded queue" rule:
//!
//! - A fixed cap ([`ConnectionPool::new`]'s `max_connections`) bounds how many
//!   connections are served concurrently. Worker threads are created **on
//!   demand**, up to the cap, and reused across connections — an idle pool holds
//!   no threads.
//! - Accepted-but-unserved sockets wait in a **bounded backlog**; a full backlog
//!   blocks the accept loop, which is the backpressure seam. Memory never grows
//!   without bound.
//! - Live pool state (accepted, completed, active, workers, cap) is published to
//!   the process metrics registry so an operator can scrape it.
//!
//! The pool is generic over the worked item so the server pools `TcpStream`s
//! while the unit tests pool plain values without opening sockets.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use redunt_ops::metrics::{Counter, Gauge, Registry};
use tracing::warn;

/// Live connection-pool statistics, backed by the process metrics registry.
///
/// Cheap to clone (every handle is an atomically-backed `Arc`); the pool and its
/// workers each hold a clone.
#[derive(Clone)]
pub struct PoolMetrics {
    accepted_total: Counter,
    completed_total: Counter,
    active: Gauge,
    workers: Gauge,
}

impl PoolMetrics {
    /// Register the pool's metrics in `registry`, fixing the cap gauge. The
    /// remaining gauges/counters start at zero and are updated as the pool runs.
    pub fn register(registry: &Registry, max_connections: usize) -> Self {
        registry
            .gauge(
                "redunt_connections_max",
                "Configured maximum concurrent client connections.",
            )
            .set(max_connections as i64);
        PoolMetrics {
            accepted_total: registry.counter(
                "redunt_connections_accepted_total",
                "Connections accepted and handed to the pool.",
            ),
            completed_total: registry.counter(
                "redunt_connections_completed_total",
                "Pooled connections whose session ended.",
            ),
            active: registry.gauge(
                "redunt_connections_active",
                "Connections currently being served by a worker.",
            ),
            workers: registry.gauge(
                "redunt_connections_workers",
                "Live connection-worker threads.",
            ),
        }
    }

    fn accepted(&self) {
        self.accepted_total.inc();
    }

    fn completed(&self) {
        self.completed_total.inc();
    }

    fn enter(&self) {
        self.active.inc();
    }

    fn exit(&self) {
        self.active.dec();
    }

    fn worker_started(&self) {
        self.workers.inc();
    }

    fn worker_stopped(&self) {
        self.workers.dec();
    }
}

/// A pool error.
#[derive(Debug, thiserror::Error)]
pub enum PoolError {
    /// The pool has been dropped, so no worker can receive the connection.
    #[error("connection pool is shut down")]
    ShutDown,
}

/// A bounded, grow-on-demand pool of connection worker threads.
pub struct ConnectionPool<T> {
    /// Hands a connection to a worker; blocks while the backlog is full.
    sender: SyncSender<T>,
    /// The shared job queue every worker receives from (a worker holds the lock
    /// only while waiting, never while serving).
    receiver: Arc<Mutex<Receiver<T>>>,
    /// How one connection is served (the server's `serve_socket`).
    serve: Arc<dyn Fn(T) + Send + Sync>,
    /// The maximum number of concurrent worker threads.
    max_connections: usize,
    /// Workers currently waiting for a job (drives on-demand growth).
    idle_workers: Arc<AtomicUsize>,
    /// Worker threads currently alive.
    live_workers: Arc<AtomicUsize>,
    /// Published pool metrics.
    metrics: PoolMetrics,
}

impl<T: Send + 'static> ConnectionPool<T> {
    /// Build a pool that serves each item with `serve`, up to `max_connections`
    /// concurrently, queueing at most `backlog` accepted items before the
    /// producer blocks. Worker threads are created lazily; none are spawned here.
    pub fn new<F>(max_connections: usize, backlog: usize, metrics: PoolMetrics, serve: F) -> Self
    where
        F: Fn(T) + Send + Sync + 'static,
    {
        let (sender, receiver) = sync_channel::<T>(backlog.max(1));
        ConnectionPool {
            sender,
            receiver: Arc::new(Mutex::new(receiver)),
            serve: Arc::new(serve),
            max_connections: max_connections.max(1),
            idle_workers: Arc::new(AtomicUsize::new(0)),
            live_workers: Arc::new(AtomicUsize::new(0)),
            metrics,
        }
    }

    /// The configured maximum number of concurrent connections.
    pub fn max_connections(&self) -> usize {
        self.max_connections
    }

    /// Hand `item` to the pool, blocking while the backlog is full (backpressure).
    ///
    /// A new worker is spawned only when every worker is busy and the cap has not
    /// been reached, so an idle pool costs no threads.
    pub fn submit(&self, item: T) -> Result<(), PoolError> {
        if self.idle_workers.load(Ordering::Acquire) == 0
            && self.live_workers.load(Ordering::Acquire) < self.max_connections
        {
            self.spawn_worker();
        }
        self.metrics.accepted();
        self.sender.send(item).map_err(|_| PoolError::ShutDown)
    }

    /// Reserve a worker slot (never exceeding the cap) and spawn its thread.
    fn spawn_worker(&self) {
        // Claim a slot atomically so concurrent `submit`s cannot exceed the cap.
        let mut live = self.live_workers.load(Ordering::Acquire);
        loop {
            if live >= self.max_connections {
                return;
            }
            match self.live_workers.compare_exchange_weak(
                live,
                live + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => live = actual,
            }
        }
        let receiver = Arc::clone(&self.receiver);
        let serve = Arc::clone(&self.serve);
        let idle = Arc::clone(&self.idle_workers);
        let live_workers = Arc::clone(&self.live_workers);
        let metrics = self.metrics.clone();
        metrics.worker_started();
        if let Err(err) = thread::Builder::new()
            .name("redunt-conn".into())
            .spawn(move || worker_loop(receiver, serve, metrics, idle, live_workers))
        {
            // A spawn failure just means one fewer worker; the connection still
            // queues and an existing/future worker will pick it up.
            warn!(error = %err, "failed to spawn connection worker");
            self.metrics.worker_stopped();
            self.live_workers.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// A worker's lifetime: block on the shared queue, serve what it receives, and
/// exit when the pool is dropped (every sender gone → `recv` errors).
fn worker_loop<T: Send + 'static>(
    receiver: Arc<Mutex<Receiver<T>>>,
    serve: Arc<dyn Fn(T) + Send + Sync>,
    metrics: PoolMetrics,
    idle: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
) {
    loop {
        idle.fetch_add(1, Ordering::AcqRel);
        let next = {
            let guard = receiver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.recv()
        };
        idle.fetch_sub(1, Ordering::AcqRel);
        match next {
            Ok(item) => {
                metrics.enter();
                serve(item);
                metrics.exit();
                metrics.completed();
            }
            Err(_) => break,
        }
    }
    live.fetch_sub(1, Ordering::AcqRel);
    metrics.worker_stopped();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Spin until `pred` holds, failing the test if it does not within 5s.
    fn wait_until(pred: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pred() {
            assert!(Instant::now() < deadline, "condition not met in time");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn serves_every_submitted_item() {
        let registry = Registry::new();
        let metrics = PoolMetrics::register(&registry, 4);
        let served = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&served);
        let pool = ConnectionPool::new(4, 8, metrics, move |_item: usize| {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        for i in 0..50 {
            pool.submit(i).unwrap();
        }
        wait_until(|| served.load(Ordering::SeqCst) == 50);

        let text = registry.render();
        assert!(text.contains("redunt_connections_max 4\n"));
        assert!(text.contains("redunt_connections_accepted_total 50\n"));
        assert!(text.contains("redunt_connections_completed_total 50\n"));
    }

    #[test]
    fn concurrency_never_exceeds_the_cap() {
        let registry = Registry::new();
        let metrics = PoolMetrics::register(&registry, 3);
        let in_flight = Arc::new(AtomicUsize::new(0));
        let observed_max = Arc::new(AtomicUsize::new(0));
        let (inflight, peak) = (Arc::clone(&in_flight), Arc::clone(&observed_max));
        let pool = ConnectionPool::new(3, 64, metrics, move |_item: usize| {
            let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(2));
            inflight.fetch_sub(1, Ordering::SeqCst);
        });

        for i in 0..40 {
            pool.submit(i).unwrap();
        }
        // Wait for every submission to be served.
        wait_until(|| {
            registry
                .render()
                .contains("redunt_connections_completed_total 40\n")
        });
        assert!(
            observed_max.load(Ordering::SeqCst) <= 3,
            "peak concurrency {} exceeded the cap",
            observed_max.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn an_idle_pool_spawns_no_workers() {
        let registry = Registry::new();
        let metrics = PoolMetrics::register(&registry, 8);
        let pool = ConnectionPool::new(8, 4, metrics, |_: usize| {});
        assert_eq!(pool.max_connections(), 8);
        // No submissions yet → no worker threads.
        assert!(registry.render().contains("redunt_connections_workers 0\n"));
    }
}
