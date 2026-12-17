//! Structured logging (WS10 / P1.4).
//!
//! The server emits **structured `tracing` events** (fields, not formatted
//! strings) and this module installs the process-wide subscriber that renders
//! them. Two renderings are supported, selected by `REDUNT_LOG_FORMAT`:
//!
//! - `text` (default) — one human-readable line per event, for a terminal.
//! - `json` — one JSON object per line (NDJSON), for a log shipper.
//!
//! The verbosity filter comes from `REDUNT_LOG` (falling back to the
//! conventional `RUST_LOG`), so an operator can raise or lower a specific
//! target without rebuilding, e.g. `REDUNT_LOG=info,redunt_server=debug`.
//!
//! ## Honesty boundary
//!
//! Instrumentation uses the [`tracing`] macros directly. If no subscriber is
//! installed the events are no-ops (zero overhead), so the library and its tests
//! never depend on a global subscriber being set. [`init`] is the only place a
//! subscriber is installed, and it is called from the binary's `main`.

use tracing_subscriber::EnvFilter;

/// How emitted events are rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable single-line text (default).
    #[default]
    Text,
    /// Newline-delimited JSON, one object per event.
    Json,
}

/// Logging configuration: an `EnvFilter` directive string and an output format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggingConfig {
    /// A `tracing` env-filter directive, e.g. `info` or `info,redunt_server=debug`.
    pub filter: String,
    /// The output rendering.
    pub format: LogFormat,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        LoggingConfig {
            filter: "info".to_string(),
            format: LogFormat::Text,
        }
    }
}

impl LoggingConfig {
    /// Read the logging configuration from the environment.
    ///
    /// `REDUNT_LOG` sets the filter; `RUST_LOG` is honored as a fallback so the
    /// conventional variable also works. `REDUNT_LOG_FORMAT` selects `text`
    /// (the default) or `json`.
    pub fn from_env() -> Result<Self, LogInitError> {
        let filter = std::env::var("REDUNT_LOG")
            .or_else(|_| std::env::var("RUST_LOG"))
            .unwrap_or_else(|_| "info".to_string());
        let format = match std::env::var("REDUNT_LOG_FORMAT") {
            Ok(raw) => parse_format(&raw)?,
            Err(_) => LogFormat::Text,
        };
        // Validate the directive now so a typo fails fast at startup, not on the
        // first event.
        EnvFilter::try_new(&filter).map_err(|e| LogInitError::Filter(e.to_string()))?;
        Ok(LoggingConfig { filter, format })
    }
}

/// Parse a `REDUNT_LOG_FORMAT` value into a [`LogFormat`].
fn parse_format(raw: &str) -> Result<LogFormat, LogInitError> {
    match raw.to_ascii_lowercase().as_str() {
        "json" => Ok(LogFormat::Json),
        "text" | "" => Ok(LogFormat::Text),
        other => Err(LogInitError::Format(other.to_string())),
    }
}

/// Install the process-wide logging subscriber.
///
/// Returns [`LogInitError::AlreadyInstalled`] if a global subscriber was already
/// set (a second call is not fatal to correctness, but is reported honestly).
pub fn init(config: &LoggingConfig) -> Result<(), LogInitError> {
    let filter =
        EnvFilter::try_new(&config.filter).map_err(|e| LogInitError::Filter(e.to_string()))?;
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let installed = match config.format {
        LogFormat::Text => builder.try_init(),
        // `flatten_event` lifts the event fields to the top level of the object,
        // so a shipper sees `{"message":...,"shard":3,...}` rather than a nested
        // `{"fields":{...}}`.
        LogFormat::Json => builder.json().flatten_event(true).try_init(),
    };
    installed.map_err(|e| LogInitError::Install(e.to_string()))
}

/// A logging configuration or installation failure.
#[derive(Debug, thiserror::Error)]
pub enum LogInitError {
    /// `REDUNT_LOG`/`RUST_LOG` was not a valid env-filter directive.
    #[error("invalid log filter: {0}")]
    Filter(String),
    /// `REDUNT_LOG_FORMAT` was neither `text` nor `json`.
    #[error("unknown REDUNT_LOG_FORMAT {0:?} (expected text or json)")]
    Format(String),
    /// A global subscriber was already installed.
    #[error("logging subscriber already installed: {0}")]
    Install(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;

    /// A `MakeWriter` that appends everything to a shared byte buffer, so a test
    /// can assert on the exact rendered events.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl<'a> MakeWriter<'a> for Capture {
        type Writer = CaptureWriter;
        fn make_writer(&'a self) -> Self::Writer {
            CaptureWriter(self.0.clone())
        }
    }

    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn default_config_is_info_text() {
        let cfg = LoggingConfig::default();
        assert_eq!(cfg.filter, "info");
        assert_eq!(cfg.format, LogFormat::Text);
    }

    #[test]
    fn json_subscriber_renders_structured_fields() {
        // Install a JSON subscriber scoped to this call, capturing its output, and
        // assert a real structured event renders its fields as top-level keys.
        let capture = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .flatten_event(true)
            .with_writer(capture.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(shard = 3u64, frames_replayed = 12u64, "recovery complete");
        });

        let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains(r#""message":"recovery complete""#), "{text}");
        assert!(text.contains(r#""shard":3"#), "{text}");
        assert!(text.contains(r#""frames_replayed":12"#), "{text}");
    }

    #[test]
    fn text_subscriber_renders_the_message() {
        let capture = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(capture.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(shards = 2u64, "runtime ready");
        });
        let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("runtime ready"), "{text}");
        assert!(text.contains("shards=2"), "{text}");
    }

    #[test]
    fn parses_the_log_format() {
        assert_eq!(parse_format("json").unwrap(), LogFormat::Json);
        assert_eq!(parse_format("JSON").unwrap(), LogFormat::Json);
        assert_eq!(parse_format("text").unwrap(), LogFormat::Text);
        assert_eq!(parse_format("").unwrap(), LogFormat::Text);
        assert!(matches!(parse_format("yaml"), Err(LogInitError::Format(_))));
    }

    #[test]
    fn a_syntactically_invalid_filter_is_rejected() {
        let cfg = LoggingConfig {
            filter: "info,=bad".to_string(),
            format: LogFormat::Text,
        };
        assert!(matches!(init(&cfg), Err(LogInitError::Filter(_))));
    }
}
