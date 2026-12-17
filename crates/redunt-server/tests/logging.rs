//! Structured-logging integration (P1.4).
//!
//! Proves the runtime actually *emits* structured events — not merely that a
//! subscriber can render them. Booting a server must write a structured recovery
//! event carrying the `recovery.md` §8 replay values as fields.

use redunt_server::config::ServerConfig;
use redunt_server::runtime::Server;
use tempfile::TempDir;

/// A JSON line-per-event rendering of everything the boot path logs.
fn capture_boot_log() -> String {
    let tmp = TempDir::new().unwrap();
    let cfg = ServerConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        tmp.path().to_path_buf(),
        2,
        8,
    )
    .unwrap();

    let log_path = tmp.path().join("boot.ndjson");
    let file = std::fs::File::create(&log_path).unwrap();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || file.try_clone().unwrap())
        .finish();

    // Boot (which opens the shards and replays their WALs) under the subscriber,
    // then stop before the accept loop.
    let server = tracing::subscriber::with_default(subscriber, || Server::bind(&cfg).unwrap());
    drop(server);

    std::fs::read_to_string(&log_path).unwrap()
}

#[test]
fn booting_the_runtime_emits_a_structured_recovery_event() {
    let log = capture_boot_log();
    assert!(
        log.contains("\"message\":\"recovery complete; runtime ready\""),
        "no recovery event in:\n{log}"
    );
    assert!(
        log.contains("\"level\":\"INFO\""),
        "no info level in:\n{log}"
    );
    // The event carries real fields, including the §8 replay metrics.
    assert!(log.contains("\"shards\":2"), "no shard field in:\n{log}");
    assert!(
        log.contains("\"frames_replayed\""),
        "no frames_replayed field in:\n{log}"
    );
    assert!(
        log.contains("\"checkpoint_lsn\""),
        "no checkpoint_lsn field in:\n{log}"
    );
}

#[test]
fn opening_shards_is_logged_at_debug_with_per_shard_recovery() {
    let log = capture_boot_log();
    // The per-shard debug event names the shard index and its replayed span.
    assert!(
        log.contains("\"message\":\"shard opened; WAL replayed\""),
        "no shard-open event in:\n{log}"
    );
    assert!(
        log.contains("\"shard\":0"),
        "no shard index field in:\n{log}"
    );
    assert!(log.contains("\"level\":\"DEBUG\""), "not debug in:\n{log}");
}
