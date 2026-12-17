//! Record-format v1 size, encode and decode benchmarks (REC-6; ADR-003,
//! `record-format.md`).
//!
//! A percentile pass in the same shape as `transactions.rs`: every workload keeps
//! its raw per-operation samples and reports nearest-rank `p50/p90/p95/p99`
//! (`redunt_bench::stats`), plus throughput, memory (RSS) and host metadata.
//!
//! | Workload | Measures |
//! |----------|----------|
//! | worked_example_size | the exact encoded size of the ADR-003 §9.2 worked example (asserted = 78 bytes) |
//! | encode_worked / decode_worked | per-record encode / decode + CRC32-verify latency on that record |
//! | encode_synthetic / decode_synthetic | the same over `redunt_bench::gen_records` (a realistic 6-field mix) |
//! | json_size_worked / json_size_synthetic | the same records encoded as JSON text (the REC-6 reference): size only |
//! | json_encode_synthetic / json_decode_synthetic | JSON serialize / parse latency over the synthetic set |
//!
//! Each per-record sample includes one `Instant::now()`/`elapsed()` pair (tens of
//! nanoseconds); that is negligible against decode but a noticeable fraction of
//! encode, so the encode percentiles are the coarser of the two and are reported
//! with that caveat. Datasets are sized through [`redunt_bench::tiers::pick`].
//!
//! ## REC-6 reference
//!
//! REC-6 asks for one established format as a design reference for ADR-003. This
//! harness adds a **JSON text reference**: the same records serialized with
//! `serde_json`, for size and encode/decode cost only — JSON stays a bounded
//! *field* type in ReduntDB and is never the record container (ADR-003,
//! `PLAN.md` §14). The [`value_to_json`] mapping is explicit and lossless
//! (`Decimal`/`Bytes`/`Timestamp` are tagged); see its documentation.

use std::hint::black_box;

use redunt_bench::gen_records;
use redunt_bench::stats::{time_ns, Latency};
use redunt_core::schema::ColumnId;
use redunt_core::{Record, RecordId, Value};

/// The ADR-003 §9.2 worked example: an exact, documented byte layout.
fn worked_example() -> Record {
    let id = RecordId::from_bytes([
        0x01, 0x91, 0xb2, 0xc3, 0xd4, 0xe5, 0x7f, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01,
    ]);
    let mut record = Record::new(
        id,
        1,
        1,
        vec![
            (ColumnId(2), Value::String("Ada".into())),
            (ColumnId(3), Value::String("ada@example.com".into())),
            (
                ColumnId(4),
                Value::Json(serde_json::json!({"region": "APAC"})),
            ),
        ],
    )
    .expect("valid worked example");
    record.record_version = 1;
    record.commit_timestamp = 1_767_000_000_000_000;
    record
}

/// The JSON reference mapping used by the REC-6 comparison.
///
/// Every [`Value`] variant maps explicitly, so nothing is silently dropped or
/// narrowed; the types JSON cannot represent natively are tagged:
///
/// | `Value` | JSON |
/// |---------|------|
/// | `Null` / `Bool` / `Int` / `Float` / `String` | the native JSON scalar |
/// | `Decimal { scale, unscaled }` | `{"decimal":{"scale":u32,"unscaled":"<i128>"}}` (`i128` exceeds JSON's number range, so it is a string) |
/// | `Bytes` | `{"bytes_hex":"<lowercase hex>"}` |
/// | `Uuid` | the canonical UUID string |
/// | `Timestamp` | `{"timestamp_us":<i64>}` (tagged so it is not confused with `Int`) |
/// | `Json` | the embedded document verbatim |
///
/// The record container maps to `{"id","table","schema","version","commit_ts",
/// "fields"}`, where `fields` is an array of `[column_id, <mapped value>]` pairs.
fn value_to_json(value: &Value) -> serde_json::Value {
    use serde_json::json;
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(f) => json!(f),
        Value::Decimal { scale, unscaled } => json!({
            "decimal": { "scale": scale, "unscaled": unscaled.to_string() }
        }),
        Value::String(s) => json!(s),
        Value::Bytes(b) => json!({ "bytes_hex": hex_encode(b) }),
        Value::Uuid(u) => json!(u.to_string()),
        Value::Timestamp(us) => json!({ "timestamp_us": us }),
        Value::Json(j) => j.clone(),
    }
}

/// Lowercase hex encoding (bytes are labelled `bytes_hex` in the mapping).
fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
    }
    out
}

/// Render a record as its JSON reference text (see [`value_to_json`]).
fn record_to_json_text(record: &Record) -> String {
    let fields: Vec<serde_json::Value> = record
        .fields
        .iter()
        .map(|(col, value)| serde_json::json!([col.0, value_to_json(value)]))
        .collect();
    let obj = serde_json::json!({
        "id": record.id.to_string(),
        "table": record.table_id,
        "schema": record.schema_version,
        "version": record.record_version,
        "commit_ts": record.commit_timestamp,
        "fields": fields,
    });
    serde_json::to_string(&obj).expect("record serialises to JSON")
}

/// One reported measurement.
struct Row {
    workload: &'static str,
    engine: &'static str,
    n: u64,
    latency: Option<Latency>,
    throughput: f64,
    unit: &'static str,
    notes: String,
}

/// Build a row from a per-operation latency sample set; `n` is the operation count.
fn lat_row(
    workload: &'static str,
    engine: &'static str,
    n: u64,
    lat: Latency,
    unit: &'static str,
    notes: String,
) -> Row {
    let secs = lat.total_ns() / 1e9;
    let throughput = if secs > 0.0 {
        n as f64 / secs
    } else {
        f64::INFINITY
    };
    Row {
        workload,
        engine,
        n,
        latency: Some(lat),
        throughput,
        unit,
        notes,
    }
}

/// Build a row from a single timed batch of `n` operations (percentiles n/a).
fn batch_row(
    workload: &'static str,
    engine: &'static str,
    n: u64,
    total_ns: u64,
    unit: &'static str,
    notes: String,
) -> Row {
    let secs = total_ns as f64 / 1e9;
    let throughput = if secs > 0.0 {
        n as f64 / secs
    } else {
        f64::INFINITY
    };
    Row {
        workload,
        engine,
        n,
        latency: None,
        throughput,
        unit,
        notes,
    }
}

/// Best-effort host metadata captured at run time (never guessed).
fn env_meta() -> String {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let hostname = read("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let os = read("/etc/os-release")
        .and_then(|s| {
            s.lines().find(|l| l.starts_with("PRETTY_NAME=")).map(|l| {
                l.trim_start_matches("PRETTY_NAME=")
                    .trim_matches('"')
                    .to_string()
            })
        })
        .unwrap_or_else(|| "unknown".into());
    let cpu = read("/proc/cpuinfo")
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split(':').nth(1))
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    let cores = std::thread::available_parallelism()
        .map(|c| c.get().to_string())
        .unwrap_or_else(|_| "unknown".into());
    format!(
        "host={hostname}; os=\"{os}\"; cpu=\"{cpu}\"; logical_cores={cores}; arch={}",
        std::env::consts::ARCH
    )
}

/// Resident set size in KiB, from `/proc/self/status` (0 on non-Linux).
fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

fn fmt_us(ns: u64) -> String {
    format!("{:.2}", ns as f64 / 1000.0)
}

fn fmt_num(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.0}")
    } else {
        "inf".into()
    }
}

fn print_report(rows: &[Row], rss_start_kib: u64, rss_end_kib: u64) {
    println!();
    println!("================================================================");
    println!(" record format v1 — percentile pass (REC-6)");
    println!("================================================================");
    println!("env-id            : (see environment.md; REC-6 run)");
    println!(
        "commit            : {}",
        option_env!("REDUNT_COMMIT").unwrap_or("see commit hash of this run")
    );
    println!(
        "tier              : {} (REDUNT_BENCH_TIER=full / REDUNT_BENCH_FULL=1 enables heavy)",
        if redunt_bench::tiers::heavy() {
            "heavy"
        } else {
            "reduced"
        }
    );
    println!("host              : {}", env_meta());
    println!(
        "memory (VmRSS)    : start {} KiB -> end {} KiB (delta {} KiB)",
        rss_start_kib,
        rss_end_kib,
        rss_end_kib as i64 - rss_start_kib as i64
    );
    println!();
    println!(
        "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} notes",
        "workload", "engine", "n", "p50_us", "p90_us", "p95_us", "p99_us", "throughput", "unit"
    );
    println!("{}", "-".repeat(150));
    for r in rows {
        let (p50, p90, p95, p99) = match &r.latency {
            Some(l) => (fmt_us(l.p50), fmt_us(l.p90), fmt_us(l.p95), fmt_us(l.p99)),
            None => ("-".into(), "-".into(), "-".into(), "-".into()),
        };
        println!(
            "{:<22} {:<7} {:>8} {:>10} {:>10} {:>10} {:>10} {:>13} {:<10} {}",
            r.workload,
            r.engine,
            r.n,
            p50,
            p90,
            p95,
            p99,
            fmt_num(r.throughput),
            r.unit,
            r.notes
        );
    }
    println!("{}", "-".repeat(150));
    println!(
        "notes: format v1 = fixed header + typed sorted field array + CRC32 trailer (ADR-003); decode always verifies the CRC32."
    );
    println!(
        "notes: percentiles are nearest-rank over raw per-operation samples (redunt_bench::stats)."
    );
    println!(
        "notes: engine=json rows are the REC-6 reference (serde_json text); see value_to_json for the lossless mapping."
    );
    println!();
}

/// Time `reps` encodes of `record`, returning the samples.
fn encode_reps(record: &Record, reps: usize) -> Vec<u64> {
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let (bytes, ns) = time_ns(|| record.encode(1 << 20).expect("fits"));
        black_box(&bytes);
        samples.push(ns);
    }
    samples
}

/// Time `reps` decodes of `bytes`, returning the samples.
fn decode_reps(bytes: &[u8], reps: usize) -> Vec<u64> {
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let (record, ns) = time_ns(|| Record::decode(bytes).expect("valid"));
        black_box(&record);
        samples.push(ns);
    }
    samples
}

fn main() {
    let _dir = tempfile::tempdir().expect("tempdir");
    let mut rows = Vec::new();
    let rss_start = rss_kib();

    // worked_example_size: the exact ADR-003 §9.2 byte layout, asserted at runtime.
    let worked = worked_example();
    let worked_bytes = worked.encode(1024).expect("encode worked example");
    assert_eq!(
        worked_bytes.len(),
        78,
        "ADR-003 §9.2 worked example = 78 bytes"
    );
    let (_, one_ns) = time_ns(|| worked.encode(1024).expect("encode worked example"));
    rows.push(batch_row(
        "worked_example_size",
        "format-v1",
        worked_bytes.len() as u64,
        one_ns,
        "bytes/s",
        format!(
            "ADR-003 §9.2 worked example: header(17) + 3 sorted fields + CRC32(4) = {} bytes \
             (asserted at runtime)",
            worked_bytes.len()
        ),
    ));

    // json_size_worked: the same worked example as JSON text, for a size reference.
    let worked_json_len = record_to_json_text(&worked).len();
    let (_, worked_json_ns) = time_ns(|| record_to_json_text(&worked));
    rows.push(batch_row(
        "json_size_worked",
        "json",
        worked_json_len as u64,
        worked_json_ns,
        "bytes/s",
        format!(
            "ADR-003 §9.2 worked example as JSON text: {} bytes vs the 78-byte binary format ({:.1}x)",
            worked_json_len,
            worked_json_len as f64 / 78.0
        ),
    ));

    // Per-record encode/decode of the worked example.
    let reps: usize = redunt_bench::tiers::pick(200_000, 2_000_000);
    rows.push(lat_row(
        "encode_worked",
        "format-v1",
        reps as u64,
        Latency::from_nanos(encode_reps(&worked, reps)),
        "encodes/s",
        "encode the 78-byte worked example; each sample includes one Instant pair (~tens of ns)"
            .into(),
    ));
    rows.push(lat_row(
        "decode_worked",
        "format-v1",
        reps as u64,
        Latency::from_nanos(decode_reps(&worked_bytes, reps)),
        "decodes/s",
        "decode + CRC32-verify the 78-byte worked example".into(),
    ));

    // Per-record encode/decode of a realistic synthetic mix.
    let n_synth: usize = redunt_bench::tiers::pick(1_000, 20_000);
    let records = gen_records(n_synth, 0x5eed_0006);
    let encoded: Vec<Vec<u8>> = records
        .iter()
        .map(|r| r.encode(1 << 20).expect("record fits inline limit"))
        .collect();
    let total_bytes: u64 = encoded.iter().map(|b| b.len() as u64).sum();
    let avg = total_bytes as f64 / n_synth as f64;

    let mut samples = Vec::with_capacity(n_synth);
    for record in &records {
        let (bytes, ns) = time_ns(|| record.encode(1 << 20).expect("fits"));
        black_box(&bytes);
        samples.push(ns);
    }
    rows.push(lat_row(
        "encode_synthetic",
        "format-v1",
        n_synth as u64,
        Latency::from_nanos(samples),
        "encodes/s",
        format!("encode {n_synth} synthetic 6-field records (avg {avg:.1} bytes each)"),
    ));

    let mut samples = Vec::with_capacity(n_synth);
    for bytes in &encoded {
        let (record, ns) = time_ns(|| Record::decode(bytes).expect("valid"));
        black_box(&record);
        samples.push(ns);
    }
    rows.push(lat_row(
        "decode_synthetic",
        "format-v1",
        n_synth as u64,
        Latency::from_nanos(samples),
        "decodes/s",
        format!("decode + CRC32-verify {n_synth} synthetic records (avg {avg:.1} bytes each)"),
    ));

    // REC-6 reference: the same synthetic records as JSON text.
    let (json_texts, json_ser_ns) = time_ns(|| {
        records
            .iter()
            .map(record_to_json_text)
            .collect::<Vec<String>>()
    });
    let json_total: u64 = json_texts.iter().map(|s| s.len() as u64).sum();
    let json_avg = json_total as f64 / n_synth as f64;
    rows.push(batch_row(
        "json_size_synthetic",
        "json",
        json_total,
        json_ser_ns,
        "bytes/s",
        format!(
            "same {n_synth} records as JSON text: avg {json_avg:.1} bytes each, {:.2}x the \
             {avg:.1}-byte binary format; one full serialize pass timed",
            json_avg / avg
        ),
    ));

    let mut samples = Vec::with_capacity(n_synth);
    for record in &records {
        let (text, ns) = time_ns(|| record_to_json_text(record));
        black_box(&text);
        samples.push(ns);
    }
    rows.push(lat_row(
        "json_encode_synthetic",
        "json",
        n_synth as u64,
        Latency::from_nanos(samples),
        "encodes/s",
        format!("serialize {n_synth} records to JSON text via serde_json (reference only)"),
    ));

    let mut samples = Vec::with_capacity(n_synth);
    for text in &json_texts {
        let (parsed, ns) =
            time_ns(|| serde_json::from_str::<serde_json::Value>(text).expect("valid JSON"));
        black_box(&parsed);
        samples.push(ns);
    }
    rows.push(lat_row(
        "json_decode_synthetic",
        "json",
        n_synth as u64,
        Latency::from_nanos(samples),
        "decodes/s",
        "parse the JSON text into a serde_json::Value (parse cost only; does not rebuild a Record — a lower bound)"
            .into(),
    ));

    let rss_end = rss_kib();
    print_report(&rows, rss_start, rss_end);
}
