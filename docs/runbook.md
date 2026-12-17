# ReduntDB Operator Runbook

Audience: whoever runs a single-node `redunt-server` — startup, inspection,
backup/restore, and failure handling. Every command and metric named here is a
real one; nothing is aspirational. Scope: the **single-node** process (Phase 1).
Cluster operations (placement, rebalancing, distributed replication) are not yet
connected to the server request path and are out of scope for this runbook.

Related reading: [`PLAN.md`](../PLAN.md) §20, [`TASKS.md`](../TASKS.md),
[`docs/plans/architecture/recovery.md`](plans/architecture/recovery.md) (recovery
semantics and the §8 metric names).

---

## 1. Build and run the process

```sh
make dev                 # build the workspace, then start redunt-server on DEV_PORT
```

`make dev` runs `make kill` first (it never kills unrelated processes), builds the
workspace, and starts `./target/debug/redunt-server` with the PID in
`.redunt-dev.pid` and its output in `.redunt-dev.log`. To run the binary directly:

```sh
DEV_PORT=7878 DEV_DIR=/var/lib/redunt ./target/debug/redunt-server
```

To stop the instance:

```sh
make kill                # PID-scoped: stops only the process `make dev` started
```

On startup the process opens one storage file per shard under `DEV_DIR`, replays
each shard's WAL, then logs a structured `recovery complete; runtime ready` event
and begins serving. Startup fails loudly (non-zero exit, message on stderr) on a
bad configuration, an unreadable data directory, or invalid TLS material — it
never silently degrades.

## 2. Configuration

Configuration is **layered**, lowest precedence first:

1. **Defaults** — every knob has a safe default, so `make dev` needs nothing set.
2. **File** — an optional JSON file named by `REDUNT_CONFIG`. It is a *partial*
   schema: name only the keys you want to override; a misspelled key is rejected
   at startup rather than silently ignored.
3. **Environment** — the variables below override the file.

The merged result is validated before use; a zero where a positive count is
required is a hard error.

### 2.1 File keys (`REDUNT_CONFIG`)

| Key | Type | Meaning |
|-----|------|---------|
| `bind` | string `"host:port"` | Listener address |
| `data_dir` | string | Data directory (one file per shard) |
| `shards` | integer ≥ 1 | Number of shard threads |
| `queue_depth` | integer ≥ 1 | Bounded per-shard inbox depth (backpressure) |
| `max_connections` | integer ≥ 1 | Maximum concurrent connections |
| `connection_backlog` | integer ≥ 1 | Accepted-but-unserved connection backlog |

Example `/etc/redunt/config.json`:

```json
{
  "bind": "0.0.0.0:7878",
  "data_dir": "/var/lib/redunt",
  "shards": 8,
  "max_connections": 256
}
```

```sh
REDUNT_CONFIG=/etc/redunt/config.json ./target/debug/redunt-server
```

Credentials and key-material paths are deliberately **not** file keys — keep them
in the environment (below), where file permissions are not the only control.

### 2.2 Environment variables

| Variable | Default | Meaning |
|----------|---------|---------|
| `DEV_BIND` | `127.0.0.1:7878` | Full listener `host:port` (wins over `DEV_PORT`) |
| `DEV_PORT` | `7878` | Bare port (replaces the port of the address so far) |
| `DEV_DIR` | `.redunt-dev` | Data directory |
| `REDUNT_SHARDS` | available parallelism (capped) | Shard threads |
| `REDUNT_QUEUE_DEPTH` | `1024` | Bounded per-shard inbox depth |
| `REDUNT_MAX_CONNECTIONS` | `64` | Maximum concurrent connections |
| `REDUNT_CONNECTION_BACKLOG` | `256` | Accepted-but-unserved connection backlog |
| `REDUNT_LOG` / `RUST_LOG` | `info` | `tracing` env-filter directive |
| `REDUNT_LOG_FORMAT` | `text` | `text` (human) or `json` (NDJSON) |
| `REDUNT_AUTH` | `disabled` | `required`/`1`/`true` or `disabled`/`0`/`false` |
| `REDUNT_AUTH_USERS` | — | Comma-separated `user:secret` list |
| `REDUNT_TLS_CERT` | — | PEM certificate chain (server) |
| `REDUNT_TLS_KEY` | — | PEM private key (server) |

## 3. Security: authentication and TLS

- **Authentication** (`REDUNT_AUTH=required` + `REDUNT_AUTH_USERS`): a
  per-connection HMAC-SHA256 challenge-response handshake. The shared secret
  never crosses the wire. A connection that fails the handshake is closed before
  any request is served. With no `REDUNT_AUTH_USERS` the process refuses to start
  in `required` mode — a required-but-unsatisfiable configuration is an error.
- **TLS** (`REDUNT_TLS_CERT` + `REDUNT_TLS_KEY`): the listener presents the PEM
  chain and encrypts each connection *before* the handshake runs. Both variables
  must be set together; setting one alone is a startup error, so a
  half-configured deployment never serves plaintext by accident.

For production, set **both**: encryption protects the wire and the handshake
proves identity.

```sh
REDUNT_AUTH=required \
REDUNT_AUTH_USERS='operator:change-me,readonly:another-secret' \
REDUNT_TLS_CERT=/etc/redunt/server.pem \
REDUNT_TLS_KEY=/etc/redunt/server.key \
DEV_DIR=/var/lib/redunt ./target/debug/redunt-server
```

## 4. Inspection

The operator CLI (`redunt-cli`) talks to a running server over the same wire
protocol. Point it with `--addr`, or reuse the server's `DEV_BIND`/`DEV_PORT`.
When the server requires authentication, pass `--user`/`--password` (or
`REDUNT_USER`/`REDUNT_PASSWORD`); for TLS, pass `--tls-ca <ca.pem>`.

```sh
redunt ping                  # liveness
redunt health                # health + commit counters
redunt ready                 # readiness from real checks (shard count, data-dir writable)
redunt metrics               # Prometheus text exposition
redunt placement             # table -> shard placement
redunt tables                # list tables
redunt indexes --table users # a table's secondary indexes
redunt projections           # maintained projections (state, rows, lag)
redunt proj-lag              # maintained projections and their lag
```

Against a hardened server:

```sh
redunt --addr 127.0.0.1:7878 --user operator --password change-me --tls-ca ca.pem health
```

### 4.1 Metrics to watch

`redunt metrics` renders the Prometheus exposition. The process's own metrics:

- Traffic: `redunt_requests_total`, `redunt_writes_total`, `redunt_errors_total`,
  `redunt_commits_total`, `redunt_records_inserted_total`,
  `redunt_request_duration_microseconds` (histogram), `redunt_uptime_seconds`,
  `redunt_shards`.
- Connection pool: `redunt_connections_max`, `redunt_connections_active`,
  `redunt_connections_workers`, `redunt_connections_accepted_total`,
  `redunt_connections_completed_total`.
- Recovery (`recovery.md` §8), fixed at boot from what replay actually did:
  `redunt_recovery_tx_redone_total`, `redunt_recovery_tx_discarded_total`,
  `redunt_recovery_records_replayed_total`, `redunt_recovery_truncated_bytes_total`,
  `redunt_recovery_wal_bytes_replayed_total`, `redunt_recovery_frames_replayed_total`,
  `redunt_recovery_checkpoint_lsn`, `redunt_recovery_duration_milliseconds`.

A steadily rising `redunt_connections_active` with a flat
`redunt_connections_completed_total` means connections are stuck; a non-zero
`redunt_recovery_truncated_bytes_total` at boot means the previous shutdown left a
torn WAL tail (handled — see §6).

## 5. Backup and restore

A backup is a single streaming, CRC-checked container over the data directory.
It is a **local** operation and requires the instance to be **stopped**, so the
files are quiescent — do not snapshot a running instance's directory.

```sh
make kill                                                  # stop the instance
redunt backup  --dir /var/lib/redunt --out /backups/redunt-$(date +%Y%m%dT%H%M%S).bin
# ...later, onto a fresh (empty) directory:
redunt restore --archive /backups/redunt-20261217T120000.bin --dir /var/lib/redunt-restored
```

The restore verifies every file's CRC and refuses a truncated or corrupted
archive rather than performing a silent partial restore. Bring the server back up
pointing at the restored directory:

```sh
DEV_DIR=/var/lib/redunt-restored ./target/debug/redunt-server
```

The restored directory is a usable database: tables, secondary indexes, and
materialized projections all survive the round trip (verified by
`crates/redunt-server/tests/backup.rs`).

**Verifying a backup.** Restore it into a scratch directory, start a temporary
server on it, and check `redunt tables` / `redunt health` before trusting it.

## 6. Failure handling

### 6.1 Crash and restart

The process is crash-safe by construction: every commit is written to a
CRC-protected WAL before it is applied, so a process killed at any point recovers
to the last committed state on restart. Recovery is **idempotent** — replaying
the WAL again never double-applies a transaction.

- A **torn WAL tail** (a partially written final frame from a crash mid-write) is
  detected and discarded; the discarded byte count appears as
  `redunt_recovery_truncated_bytes_total`.
- In-flight, uncommitted transactions are discarded —
  `redunt_recovery_tx_discarded_total`.
- Projections missed during a crash are left *stale* (never corrupt) and converge
  on the next write; `redunt proj-lag` shows any `pending_changes`.

To restart after a crash, just start the process again on the same `DEV_DIR`.

### 6.2 Readiness

`redunt ready` reports readiness from **real** checks — the process is ready only
when it has shards and its data directory is writable. Wire it into a load
balancer or orchestrator health check; do not route traffic before it is ready.

### 6.3 Logs

Logging is structured (`tracing`). Set `REDUNT_LOG_FORMAT=json` to ship NDJSON to
a log collector, and `REDUNT_LOG=info,redunt_server=debug` to raise verbosity for
the server target without rebuilding. Unauthenticated or malformed connections,
TLS setup failures, and accept/pool errors are logged with the peer address.

### 6.4 Fault matrix

The integrated crash-recovery behaviour (crash before the WAL write, after the WAL
sync, during replay, during an index update, during projection maintenance, and
during backup) is exercised by
[`crates/redunt-server/tests/faults.rs`](../crates/redunt-server/tests/faults.rs)
with **real process termination** (SIGABRT), never simulated panics.

## 7. Troubleshooting

| Symptom | Likely cause | Action |
|---------|--------------|--------|
| Startup exits with `invalid config file …` | Unknown key or bad JSON in `REDUNT_CONFIG` | Fix the named key; the message names the file |
| Startup exits with `REDUNT_TLS_CERT and REDUNT_TLS_KEY must be set together` | Only one TLS variable set | Set both, or neither |
| Startup exits with `REDUNT_AUTH=required but … names no users` | Auth required with no credentials | Set `REDUNT_AUTH_USERS` |
| `redunt ready` is false | Data directory not writable, or no shards | Check permissions/ownership of `DEV_DIR` |
| `redunt <cmd>` refuses to connect | Server bound elsewhere, or auth/TLS mismatch | Match `--addr`; pass `--user`/`--password` and `--tls-ca` |
| High `redunt_connections_active`, flat completions | Slow or stuck handlers | Inspect request latency histogram; check host load |
| `redunt_recovery_truncated_bytes_total` > 0 after a restart | Prior crash left a torn WAL tail | Expected; recovery handled it. Investigate the crash cause |

## 8. Reference

- Recovery semantics and §8 metric definitions:
  [`docs/plans/architecture/recovery.md`](plans/architecture/recovery.md)
- The quality gate (`make check`) and development contract: [`PLAN.md`](../PLAN.md) §16.
- Configuration keys and their validation:
  `crates/redunt-server/src/config.rs`
- Wire protocol, authentication, and TLS:
  `crates/redunt-server/src/{protocol,auth,tls}.rs`
