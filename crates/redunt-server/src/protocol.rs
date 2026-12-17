//! The ReduntDB wire protocol (WS6/M6).
//!
//! A deliberately minimal, dependency-free framing over a `TcpStream`. The wire is
//! **not** gRPC/Tonic (that is an explicit Phase 1 option, `phase-1-roadmap.md`
//! WS6): it is a length-prefixed, CRC-checked, versioned binary frame carrying a
//! [`Request`] or a [`Response`]. Everything the internal subsystems speak
//! ([`redunt_core::Value`], [`redunt_core::RecordId`], [`redunt_query::Predicate`])
//! is encoded with the same primitives the record codec uses
//! ([`redunt_core::codec`]), so there is one integer encoding in the system.
//!
//! ## Frame layout
//!
//! ```text
//! frame := len:u32_le || crc32:u32_le || body[len]
//! body  := wire_version:u8 || kind:u8 || args...
//! ```
//!
//! `crc32` covers `body` (version + kind + args). A reader rejects a frame whose
//! length exceeds [`MAX_FRAME_BYTES`], whose CRC does not match, or whose
//! `wire_version`/`kind` is unknown — it never trusts a remote length.

use std::io::{self, Read, Write};

use redunt_core::codec::{
    read_bytes, read_uvarint, read_uvarint128, unzigzag_i128, unzigzag_i64, write_uvarint,
    write_uvarint128, zigzag_i128, zigzag_i64,
};
use redunt_core::schema::ColumnId;
use redunt_core::{RecordId, Value};
use redunt_index::IndexKind;

/// Wire format version. Bumped on any incompatible change; a reader refuses a
/// version it does not implement rather than guessing.
pub const WIRE_VERSION: u8 = 1;

/// Largest accepted frame body. Guards against a hostile/huge length prefix.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Highest accepted request/response argument count, so a small hostile frame can
/// never ask us to pre-allocate an enormous vector.
const MAX_COLLECTION_LEN: usize = 1_000_000;

/// A protocol-level error: framing, CRC, version, or malformed arguments.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// Underlying socket/IO failure.
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// A frame body exceeded [`MAX_FRAME_BYTES`].
    #[error("frame too large: {0} bytes")]
    FrameTooLarge(usize),
    /// The frame CRC did not match its body (corruption or a bad peer).
    #[error("frame crc mismatch")]
    CrcMismatch,
    /// The wire version is not [`WIRE_VERSION`].
    #[error("unsupported wire version: {0}")]
    UnsupportedVersion(u8),
    /// The message kind byte is unknown.
    #[error("unknown message kind: {0:#x}")]
    UnknownKind(u8),
    /// The argument bytes ended before the message was complete.
    #[error("truncated {what}: needed {needed} bytes, {available} available")]
    Truncated {
        /// Which field was being read.
        what: &'static str,
        /// Bytes the field needed.
        needed: usize,
        /// Bytes that were actually available.
        available: usize,
    },
    /// A length field was implausibly large or a UTF-8/length invariant failed.
    #[error("malformed {what}")]
    Malformed {
        /// Which field failed to decode.
        what: &'static str,
    },
}

/// Convenience result for protocol encode/decode.
pub type Result<T> = std::result::Result<T, ProtocolError>;

/// CRC32 (IEEE) over `bytes`, as used by the record/WAL framing too.
fn crc32(bytes: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(bytes);
    h.finalize()
}

// ---------------------------------------------------------------------------
// Public message types
// ---------------------------------------------------------------------------

/// A comparison operator in a wire predicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    /// `column = value`
    Eq,
    /// `column <> value`
    Ne,
    /// `column < value`
    Lt,
    /// `column <= value`
    Le,
    /// `column > value`
    Gt,
    /// `column >= value`
    Ge,
    /// `column IS NULL`
    IsNull,
    /// `column IS NOT NULL`
    IsNotNull,
}

impl CmpOp {
    fn tag(self) -> u8 {
        match self {
            CmpOp::Eq => 0,
            CmpOp::Ne => 1,
            CmpOp::Lt => 2,
            CmpOp::Le => 3,
            CmpOp::Gt => 4,
            CmpOp::Ge => 5,
            CmpOp::IsNull => 6,
            CmpOp::IsNotNull => 7,
        }
    }

    fn from_tag(t: u8) -> Option<Self> {
        Some(match t {
            0 => CmpOp::Eq,
            1 => CmpOp::Ne,
            2 => CmpOp::Lt,
            3 => CmpOp::Le,
            4 => CmpOp::Gt,
            5 => CmpOp::Ge,
            6 => CmpOp::IsNull,
            7 => CmpOp::IsNotNull,
            _ => return None,
        })
    }

    /// Whether this operator carries a value operand.
    fn has_value(self) -> bool {
        !matches!(self, CmpOp::IsNull | CmpOp::IsNotNull)
    }
}

/// One `column <op> value?` comparison. A query's predicate is the conjunction
/// of its comparisons.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCmp {
    /// The column being compared.
    pub column: ColumnId,
    /// The operator.
    pub op: CmpOp,
    /// The right-hand operand (`None` for `IS [NOT] NULL`).
    pub value: Option<Value>,
}

/// A requested output order: one column and a direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireSort {
    /// The sort column.
    pub column: ColumnId,
    /// `true` for ascending.
    pub ascending: bool,
}

/// A client request.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Liveness probe.
    Ping,
    /// Server health + counters.
    Health,
    /// Create a table with the given column ids (idempotent per name).
    CreateTable {
        /// Logical table name.
        name: String,
    },
    /// List every table the cluster knows.
    ListTables,
    /// Insert records into a table.
    Insert {
        /// Target table name.
        table: String,
        /// Field tuples per record (column id, value).
        records: Vec<Vec<(ColumnId, Value)>>,
    },
    /// Read one record by id.
    Get {
        /// Target table name.
        table: String,
        /// Record id.
        id: RecordId,
    },
    /// Replace a record's fields.
    Update {
        /// Target table name.
        table: String,
        /// Record id.
        id: RecordId,
        /// New field tuple (column id, value).
        fields: Vec<(ColumnId, Value)>,
    },
    /// Logically delete a record.
    Delete {
        /// Target table name.
        table: String,
        /// Record id.
        id: RecordId,
    },
    /// Run a flat query against a table.
    Query {
        /// Target table name.
        table: String,
        /// Conjunctive comparisons (`AND`).
        predicate: Vec<WireCmp>,
        /// Requested order.
        sort: Vec<WireSort>,
        /// Requested page size.
        limit: Option<usize>,
        /// Opaque continuation cursor from a previous page.
        cursor: Option<Vec<u8>>,
    },
    /// Readiness probe, reflecting real process state (WS10/M10).
    Ready,
    /// Prometheus text exposition of the process's metrics (WS10/M10).
    Metrics,
    /// Operator view: the single-node table → shard placement (WS10/M10).
    Placement,
    /// Operator view: maintained projections and their lag (WS10/M10).
    ProjectionLag,
    /// Declare a secondary index on a table (index DDL, P1.1). A zero
    /// `index_id` asks the server to allocate the next free id for the table.
    CreateIndex {
        /// Target table name.
        table: String,
        /// Stable index id, or 0 to allocate.
        index_id: u64,
        /// Ordered (range/prefix) or hash (equality) structure.
        kind: IndexKind,
        /// Indexed columns, leading component first.
        columns: Vec<ColumnId>,
    },
    /// Drop a secondary index and every entry it owns (index DDL, P1.1).
    DropIndex {
        /// Target table name.
        table: String,
        /// The index to remove.
        index_id: u64,
    },
    /// List a table's declared secondary indexes (P1.1).
    ListIndexes {
        /// Target table name.
        table: String,
    },
    /// Create a physical projection from its encoded definition and
    /// optionally backfill it (projection DDL, P1.1). `table` is the anchor
    /// table, used only to route the request to the owning shard.
    CreateProjection {
        /// Anchor table name (routing only).
        table: String,
        /// The encoded [`redunt_projection::ProjectionDefinition`].
        definition: Vec<u8>,
        /// Whether to backfill existing source rows immediately.
        build: bool,
    },
    /// Drop a projection by name, retracting its materialized rows (P1.1).
    DropProjection {
        /// Projection name.
        name: String,
    },
    /// List every maintained projection (P1.1).
    ListProjections,
    /// Begin authentication: ask the server for a challenge nonce. Sent as the
    /// first frame on a connection when the client holds credentials; a server
    /// that does not require authentication answers [`Response::AuthOk`]
    /// immediately (wire authentication, P1.4c).
    AuthStart,
    /// Answer the server's challenge with a username and its proof — the
    /// `HMAC-SHA256(secret, nonce)` the server recomputes and verifies (P1.4c).
    Authenticate {
        /// The client's username.
        user: String,
        /// The HMAC-SHA256 proof over the server's challenge nonce.
        proof: Vec<u8>,
    },
}

/// A server response.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// Reply to [`Request::Ping`].
    Pong,
    /// Reply to [`Request::Health`].
    Health(HealthInfo),
    /// Table created (or already existed).
    TableCreated {
        /// Stable numeric table id.
        table_id: u64,
    },
    /// Reply to [`Request::ListTables`].
    Tables(Vec<String>),
    /// Reply to [`Request::Insert`].
    Inserted(Vec<RecordId>),
    /// Reply to [`Request::Get`] (`None` = not found).
    Record(Option<WireRecord>),
    /// Reply to [`Request::Update`].
    Updated,
    /// Reply to [`Request::Delete`].
    Deleted,
    /// Reply to [`Request::Query`].
    Page(WirePage),
    /// Reply to [`Request::Ready`]: whether the process is ready to serve.
    Ready(bool),
    /// Reply to [`Request::Metrics`]: the Prometheus text exposition.
    Metrics(String),
    /// Reply to [`Request::Placement`]: a rendered table → shard placement.
    Placement(String),
    /// Reply to [`Request::ProjectionLag`].
    ProjectionLag(Vec<WireLag>),
    /// Reply to [`Request::CreateIndex`]: the index id (allocated or given).
    IndexCreated {
        /// The created index's stable id.
        index_id: u64,
    },
    /// Reply to [`Request::DropIndex`]: whether an index was actually removed.
    IndexDropped {
        /// `true` when an index was present and removed.
        dropped: bool,
    },
    /// Reply to [`Request::ListIndexes`].
    Indexes(Vec<WireIndex>),
    /// Reply to [`Request::CreateProjection`].
    ProjectionCreated {
        /// The allocated projection id.
        id: u32,
        /// Rows materialized by an immediate build (0 when not built).
        rows: u64,
    },
    /// Reply to [`Request::DropProjection`]: whether a projection was removed.
    ProjectionDropped {
        /// `true` when a projection was present and removed.
        dropped: bool,
    },
    /// Reply to [`Request::ListProjections`].
    Projections(Vec<WireProjection>),
    /// Reply to [`Request::AuthStart`] on a server that requires authentication:
    /// a fresh nonce to prove against (P1.4c).
    AuthChallenge {
        /// The challenge nonce.
        nonce: Vec<u8>,
    },
    /// The connection is authenticated (or authentication is not required): the
    /// handshake succeeded and requests may proceed (P1.4c).
    AuthOk,
    /// A typed error; the code distinguishes not-found, conflict, etc.
    Error {
        /// Stable error code (see [`ErrorCode`]).
        code: u16,
        /// Human-readable message.
        message: String,
    },
}

/// Stable error codes carried by [`Response::Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ErrorCode {
    /// The table does not exist.
    UnknownTable = 1,
    /// The record does not exist.
    NotFound = 2,
    /// An optimistic write conflict occurred.
    Conflict = 3,
    /// The request was malformed.
    BadRequest = 4,
    /// A resource ceiling was hit.
    ResourceLimit = 5,
    /// The connection is not authenticated (wire authentication, P1.4c).
    Unauthorized = 6,
    /// Any other internal error.
    Internal = 255,
}

/// Server health snapshot (an admin endpoint's payload).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthInfo {
    /// `"ok"` when the process is serving.
    pub status: String,
    /// Number of shards in the runtime.
    pub shards: usize,
    /// Process uptime in milliseconds.
    pub uptime_ms: u64,
    /// Committed transactions observed by the runtime.
    pub commits: u64,
}

/// A record as carried on the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRecord {
    /// Record id.
    pub id: RecordId,
    /// Field tuples in stored order.
    pub fields: Vec<(ColumnId, Value)>,
}

/// One projected query row.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRow {
    /// Record id.
    pub id: RecordId,
    /// Projected `(column, value)` pairs.
    pub values: Vec<(ColumnId, Value)>,
}

/// A page of query results.
#[derive(Clone, Debug, PartialEq)]
pub struct WirePage {
    /// The returned rows.
    pub rows: Vec<WireRow>,
    /// Continuation cursor, or `None` when the result set is exhausted.
    pub next_cursor: Option<Vec<u8>>,
    /// Index/version entries examined.
    pub scanned: usize,
}

/// One maintained projection's lag, as carried on the wire (WS10/M10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireLag {
    /// Projection name.
    pub name: String,
    /// `CommitTs` of the last source commit incorporated into the projection.
    pub last_applied_source_commit: u64,
    /// Change events not yet applied.
    pub pending_changes: u64,
    /// Terminal update failures requiring operator attention.
    pub failed_update_count: u64,
    /// Wall-clock µs of the last successful maintenance pass (0 = never).
    pub last_successful_sync_micros: i64,
}

/// One declared secondary index, as carried on the wire (index DDL, P1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireIndex {
    /// Stable index id (namespaces the index's entries).
    pub index_id: u64,
    /// Ordered (range/prefix) or hash (equality) structure.
    pub kind: IndexKind,
    /// Indexed columns, leading component first.
    pub columns: Vec<ColumnId>,
}

/// One maintained projection's identity, state and lag, as carried on the wire
/// (projection DDL, P1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireProjection {
    /// Stable projection id.
    pub id: u32,
    /// Projection name.
    pub name: String,
    /// Lifecycle state (`DEFINED`/`BUILDING`/`READY`/`FAILED`).
    pub state: String,
    /// The authoritative source table ids this projection reads.
    pub source_tables: Vec<u64>,
    /// `CommitTs` of the last source commit incorporated.
    pub last_applied_source_commit: u64,
    /// Change events not yet applied.
    pub pending_changes: u64,
    /// Terminal update failures requiring operator attention.
    pub failed_update_count: u64,
    /// Materialized rows in the current generation (0 when not READY).
    pub rows: u64,
    /// Wall-clock µs of the last successful maintenance pass (0 = never).
    pub last_successful_sync_micros: i64,
}

// ---------------------------------------------------------------------------
// Value codec (mirrors the record-format value tags)
// ---------------------------------------------------------------------------

/// Encode a [`Value`] with the record-format type tags.
pub fn write_value(buf: &mut Vec<u8>, value: &Value) {
    buf.push(value.type_tag());
    match value {
        Value::Null => {}
        Value::Bool(b) => buf.push(u8::from(*b)),
        Value::Int(i) => write_uvarint(buf, zigzag_i64(*i)),
        Value::Float(f) => buf.extend_from_slice(&f.to_bits().to_le_bytes()),
        Value::Decimal { scale, unscaled } => {
            write_uvarint(buf, u64::from(*scale));
            write_uvarint128(buf, zigzag_i128(*unscaled));
        }
        Value::String(s) => {
            write_uvarint(buf, s.len() as u64);
            buf.extend_from_slice(s.as_bytes());
        }
        Value::Bytes(b) => {
            write_uvarint(buf, b.len() as u64);
            buf.extend_from_slice(b);
        }
        Value::Uuid(u) => buf.extend_from_slice(u.as_bytes()),
        Value::Timestamp(t) => write_uvarint(buf, zigzag_i64(*t)),
        Value::Json(j) => {
            let text = j.to_string();
            write_uvarint(buf, text.len() as u64);
            buf.extend_from_slice(text.as_bytes());
        }
    }
}

/// Decode a [`Value`] written by [`write_value`].
pub fn read_value(buf: &[u8], pos: &mut usize) -> Result<Value> {
    let tag = take_u8(buf, pos)?;
    Ok(match tag {
        0x00 => Value::Null,
        0x01 => Value::Bool(take_u8(buf, pos)? != 0),
        0x02 => Value::Int(unzigzag_i64(read_uvarint(buf, pos).map_err(uvarint)?)),
        0x03 => {
            let bytes = take(buf, pos, 8, "float")?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(bytes);
            Value::Float(f64::from_bits(u64::from_le_bytes(arr)))
        }
        0x04 => {
            let scale = read_uvarint(buf, pos).map_err(uvarint)? as u32;
            let unscaled = unzigzag_i128(read_uvarint128(buf, pos).map_err(uvarint)?);
            Value::Decimal { scale, unscaled }
        }
        0x05 => {
            let len = checked_len(buf, pos, "string")?;
            let bytes = take(buf, pos, len, "string")?;
            let s = std::str::from_utf8(bytes)
                .map_err(|_| ProtocolError::Malformed { what: "string" })?
                .to_string();
            Value::String(s)
        }
        0x06 => {
            let len = checked_len(buf, pos, "bytes")?;
            Value::Bytes(take(buf, pos, len, "bytes")?.to_vec())
        }
        0x07 => {
            let bytes = take(buf, pos, 16, "uuid")?;
            let mut arr = [0u8; 16];
            arr.copy_from_slice(bytes);
            Value::Uuid(uuid::Uuid::from_bytes(arr))
        }
        0x08 => Value::Timestamp(unzigzag_i64(read_uvarint(buf, pos).map_err(uvarint)?)),
        0x09 => {
            let len = checked_len(buf, pos, "json")?;
            let bytes = take(buf, pos, len, "json")?;
            let text = std::str::from_utf8(bytes)
                .map_err(|_| ProtocolError::Malformed { what: "json" })?;
            let json = serde_json::from_str(text)
                .map_err(|_| ProtocolError::Malformed { what: "json" })?;
            Value::Json(json)
        }
        other => {
            let _ = other;
            return Err(ProtocolError::Malformed { what: "value tag" });
        }
    })
}

/// Write a length-prefixed UTF-8 string.
fn write_string(buf: &mut Vec<u8>, s: &str) {
    write_uvarint(buf, s.len() as u64);
    buf.extend_from_slice(s.as_bytes());
}

/// Read a length-prefixed UTF-8 string.
fn read_string(buf: &[u8], pos: &mut usize) -> Result<String> {
    let len = checked_len(buf, pos, "string")?;
    let bytes = take(buf, pos, len, "string")?;
    std::str::from_utf8(bytes)
        .map(|s| s.to_string())
        .map_err(|_| ProtocolError::Malformed { what: "string" })
}

/// Write a length-prefixed byte string (e.g. a nonce or an auth proof).
pub(crate) fn write_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    write_uvarint(buf, bytes.len() as u64);
    buf.extend_from_slice(bytes);
}

/// Read a length-prefixed byte string written by [`write_bytes`].
pub(crate) fn read_bytes_field(buf: &[u8], pos: &mut usize) -> Result<Vec<u8>> {
    let len = checked_len(buf, pos, "bytes")?;
    Ok(take(buf, pos, len, "bytes")?.to_vec())
}

/// Write an optional bytestring (present flag + length-prefixed bytes).
fn write_opt_bytes(buf: &mut Vec<u8>, value: &Option<Vec<u8>>) {
    match value {
        Some(b) => {
            buf.push(1);
            write_uvarint(buf, b.len() as u64);
            buf.extend_from_slice(b);
        }
        None => buf.push(0),
    }
}

/// Read an optional bytestring written by [`write_opt_bytes`].
fn read_opt_bytes(buf: &[u8], pos: &mut usize) -> Result<Option<Vec<u8>>> {
    match take_u8(buf, pos)? {
        0 => Ok(None),
        1 => {
            let len = checked_len(buf, pos, "bytes")?;
            Ok(Some(take(buf, pos, len, "bytes")?.to_vec()))
        }
        _ => Err(ProtocolError::Malformed {
            what: "option flag",
        }),
    }
}

/// Write a record id (16 raw bytes).
fn write_id(buf: &mut Vec<u8>, id: &RecordId) {
    buf.extend_from_slice(id.as_bytes());
}

/// Read a record id (16 raw bytes).
fn read_id(buf: &[u8], pos: &mut usize) -> Result<RecordId> {
    let bytes = take(buf, pos, 16, "record id")?;
    let mut arr = [0u8; 16];
    arr.copy_from_slice(bytes);
    Ok(RecordId::from_bytes(arr))
}

/// Write a `(column, value)` tuple list.
fn write_fields(buf: &mut Vec<u8>, fields: &[(ColumnId, Value)]) {
    write_uvarint(buf, fields.len() as u64);
    for (col, value) in fields {
        write_uvarint(buf, u64::from(col.0));
        write_value(buf, value);
    }
}

/// Read a `(column, value)` tuple list.
fn read_fields(buf: &[u8], pos: &mut usize) -> Result<Vec<(ColumnId, Value)>> {
    let n = checked_len(buf, pos, "field count")?;
    let mut out = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        let col = read_uvarint(buf, pos).map_err(uvarint)? as u32;
        let value = read_value(buf, pos)?;
        out.push((ColumnId(col), value));
    }
    Ok(out)
}

/// Write an [`IndexKind`] as its wire tag.
fn write_index_kind(buf: &mut Vec<u8>, kind: IndexKind) {
    buf.push(match kind {
        IndexKind::Hash => 0,
        IndexKind::Ordered => 1,
    });
}

/// Read an [`IndexKind`] wire tag.
fn read_index_kind(buf: &[u8], pos: &mut usize) -> Result<IndexKind> {
    match take_u8(buf, pos)? {
        0 => Ok(IndexKind::Hash),
        1 => Ok(IndexKind::Ordered),
        _ => Err(ProtocolError::Malformed { what: "index kind" }),
    }
}

/// Write a length-prefixed column-id list.
fn write_columns(buf: &mut Vec<u8>, columns: &[ColumnId]) {
    write_uvarint(buf, columns.len() as u64);
    for column in columns {
        write_uvarint(buf, u64::from(column.0));
    }
}

/// Read a length-prefixed column-id list.
fn read_columns(buf: &[u8], pos: &mut usize) -> Result<Vec<ColumnId>> {
    let n = checked_len(buf, pos, "column count")?;
    let mut out = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        out.push(ColumnId(read_uvarint(buf, pos).map_err(uvarint)? as u32));
    }
    Ok(out)
}

/// Write a length-prefixed `u64` list (e.g. source table ids).
fn write_u64_vec(buf: &mut Vec<u8>, values: &[u64]) {
    write_uvarint(buf, values.len() as u64);
    for value in values {
        write_uvarint(buf, *value);
    }
}

/// Read a length-prefixed `u64` list.
fn read_u64_vec(buf: &[u8], pos: &mut usize) -> Result<Vec<u64>> {
    let n = checked_len(buf, pos, "u64 count")?;
    let mut out = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        out.push(read_uvarint(buf, pos).map_err(uvarint)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Low-level byte helpers
// ---------------------------------------------------------------------------

fn uvarint(e: redunt_core::Error) -> ProtocolError {
    let _ = e;
    ProtocolError::Malformed { what: "varint" }
}

fn take_u8(buf: &[u8], pos: &mut usize) -> Result<u8> {
    let b = take(buf, pos, 1, "byte")?;
    Ok(b[0])
}

fn take<'a>(buf: &'a [u8], pos: &mut usize, len: usize, what: &'static str) -> Result<&'a [u8]> {
    read_bytes(buf, pos, len).map_err(|_| ProtocolError::Truncated {
        what,
        needed: len,
        available: buf.len().saturating_sub(*pos),
    })
}

/// Read a length prefix and validate it is a plausible collection size.
fn checked_len(buf: &[u8], pos: &mut usize, what: &'static str) -> Result<usize> {
    let raw = read_uvarint(buf, pos).map_err(uvarint)?;
    if raw as usize > MAX_COLLECTION_LEN {
        return Err(ProtocolError::Malformed { what });
    }
    Ok(raw as usize)
}

// ---------------------------------------------------------------------------
// Request / Response encoding
// ---------------------------------------------------------------------------

const KIND_PING: u8 = 0x01;
const KIND_HEALTH: u8 = 0x02;
const KIND_CREATE_TABLE: u8 = 0x03;
const KIND_LIST_TABLES: u8 = 0x04;
const KIND_INSERT: u8 = 0x05;
const KIND_GET: u8 = 0x06;
const KIND_UPDATE: u8 = 0x07;
const KIND_DELETE: u8 = 0x08;
const KIND_QUERY: u8 = 0x09;
const KIND_READY: u8 = 0x0A;
const KIND_METRICS: u8 = 0x0B;
const KIND_PLACEMENT: u8 = 0x0C;
const KIND_PROJECTION_LAG: u8 = 0x0D;
const KIND_CREATE_INDEX: u8 = 0x0E;
const KIND_DROP_INDEX: u8 = 0x0F;
const KIND_LIST_INDEXES: u8 = 0x10;
const KIND_CREATE_PROJECTION: u8 = 0x11;
const KIND_DROP_PROJECTION: u8 = 0x12;
const KIND_LIST_PROJECTIONS: u8 = 0x13;
const KIND_AUTH_START: u8 = 0x14;
const KIND_AUTHENTICATE: u8 = 0x15;
const KIND_PONG: u8 = 0x81;
const KIND_HEALTH_RES: u8 = 0x82;
const KIND_TABLE_CREATED: u8 = 0x83;
const KIND_TABLES: u8 = 0x84;
const KIND_INSERTED: u8 = 0x85;
const KIND_RECORD: u8 = 0x86;
const KIND_UPDATED: u8 = 0x87;
const KIND_DELETED: u8 = 0x88;
const KIND_PAGE: u8 = 0x89;
const KIND_READY_RES: u8 = 0x8A;
const KIND_METRICS_RES: u8 = 0x8B;
const KIND_PLACEMENT_RES: u8 = 0x8C;
const KIND_PROJECTION_LAG_RES: u8 = 0x8D;
const KIND_INDEX_CREATED: u8 = 0x8E;
const KIND_INDEX_DROPPED: u8 = 0x8F;
const KIND_INDEXES: u8 = 0x90;
const KIND_PROJECTION_CREATED: u8 = 0x91;
const KIND_PROJECTION_DROPPED: u8 = 0x92;
const KIND_PROJECTIONS: u8 = 0x93;
const KIND_AUTH_CHALLENGE: u8 = 0x94;
const KIND_AUTH_OK: u8 = 0x95;
const KIND_ERROR: u8 = 0xff;

pub(crate) fn encode_body(kind: u8, args: Vec<u8>) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 + args.len());
    body.push(WIRE_VERSION);
    body.push(kind);
    body.extend_from_slice(&args);
    body
}

/// Encode a [`Request`] into a framed byte buffer ready to write to a socket.
pub fn encode_request(req: &Request) -> Vec<u8> {
    let kind = match req {
        Request::Ping => KIND_PING,
        Request::Health => KIND_HEALTH,
        Request::CreateTable { .. } => KIND_CREATE_TABLE,
        Request::ListTables => KIND_LIST_TABLES,
        Request::Insert { .. } => KIND_INSERT,
        Request::Get { .. } => KIND_GET,
        Request::Update { .. } => KIND_UPDATE,
        Request::Delete { .. } => KIND_DELETE,
        Request::Query { .. } => KIND_QUERY,
        Request::Ready => KIND_READY,
        Request::Metrics => KIND_METRICS,
        Request::Placement => KIND_PLACEMENT,
        Request::ProjectionLag => KIND_PROJECTION_LAG,
        Request::CreateIndex { .. } => KIND_CREATE_INDEX,
        Request::DropIndex { .. } => KIND_DROP_INDEX,
        Request::ListIndexes { .. } => KIND_LIST_INDEXES,
        Request::CreateProjection { .. } => KIND_CREATE_PROJECTION,
        Request::DropProjection { .. } => KIND_DROP_PROJECTION,
        Request::ListProjections => KIND_LIST_PROJECTIONS,
        Request::AuthStart => KIND_AUTH_START,
        Request::Authenticate { .. } => KIND_AUTHENTICATE,
    };
    let mut args = Vec::new();
    match req {
        Request::Ping
        | Request::Health
        | Request::ListTables
        | Request::Ready
        | Request::Metrics
        | Request::Placement
        | Request::ProjectionLag
        | Request::ListProjections => {}
        Request::CreateTable { name } => write_string(&mut args, name),
        Request::Insert { table, records } => {
            write_string(&mut args, table);
            write_uvarint(&mut args, records.len() as u64);
            for record in records {
                write_fields(&mut args, record);
            }
        }
        Request::Get { table, id } => {
            write_string(&mut args, table);
            write_id(&mut args, id);
        }
        Request::Update { table, id, fields } => {
            write_string(&mut args, table);
            write_id(&mut args, id);
            write_fields(&mut args, fields);
        }
        Request::Delete { table, id } => {
            write_string(&mut args, table);
            write_id(&mut args, id);
        }
        Request::Query {
            table,
            predicate,
            sort,
            limit,
            cursor,
        } => {
            write_string(&mut args, table);
            write_uvarint(&mut args, predicate.len() as u64);
            for cmp in predicate {
                write_uvarint(&mut args, u64::from(cmp.column.0));
                args.push(cmp.op.tag());
                // A value operand (and its present-flag) is written only for
                // operators that carry one; `IS [NOT] NULL` has none, mirroring
                // the decoder so the two never desync.
                if cmp.op.has_value() {
                    match &cmp.value {
                        Some(v) => {
                            args.push(1);
                            write_value(&mut args, v);
                        }
                        None => args.push(0),
                    }
                }
            }
            write_uvarint(&mut args, sort.len() as u64);
            for s in sort {
                write_uvarint(&mut args, u64::from(s.column.0));
                args.push(u8::from(s.ascending));
            }
            match limit {
                Some(l) => {
                    args.push(1);
                    write_uvarint(&mut args, *l as u64);
                }
                None => args.push(0),
            }
            write_opt_bytes(&mut args, cursor);
        }
        Request::CreateIndex {
            table,
            index_id,
            kind,
            columns,
        } => {
            write_string(&mut args, table);
            write_uvarint(&mut args, *index_id);
            write_index_kind(&mut args, *kind);
            write_columns(&mut args, columns);
        }
        Request::DropIndex { table, index_id } => {
            write_string(&mut args, table);
            write_uvarint(&mut args, *index_id);
        }
        Request::ListIndexes { table } => write_string(&mut args, table),
        Request::CreateProjection {
            table,
            definition,
            build,
        } => {
            write_string(&mut args, table);
            write_uvarint(&mut args, definition.len() as u64);
            args.extend_from_slice(definition);
            args.push(u8::from(*build));
        }
        Request::DropProjection { name } => write_string(&mut args, name),
        Request::AuthStart => {}
        Request::Authenticate { user, proof } => {
            write_string(&mut args, user);
            write_bytes(&mut args, proof);
        }
    }
    frame(encode_body(kind, args))
}

/// Encode a [`Response`] into a framed byte buffer ready to write to a socket.
pub fn encode_response(resp: &Response) -> Vec<u8> {
    let kind = match resp {
        Response::Pong => KIND_PONG,
        Response::Health(_) => KIND_HEALTH_RES,
        Response::TableCreated { .. } => KIND_TABLE_CREATED,
        Response::Tables(_) => KIND_TABLES,
        Response::Inserted(_) => KIND_INSERTED,
        Response::Record(_) => KIND_RECORD,
        Response::Updated => KIND_UPDATED,
        Response::Deleted => KIND_DELETED,
        Response::Page(_) => KIND_PAGE,
        Response::Ready(_) => KIND_READY_RES,
        Response::Metrics(_) => KIND_METRICS_RES,
        Response::Placement(_) => KIND_PLACEMENT_RES,
        Response::ProjectionLag(_) => KIND_PROJECTION_LAG_RES,
        Response::IndexCreated { .. } => KIND_INDEX_CREATED,
        Response::IndexDropped { .. } => KIND_INDEX_DROPPED,
        Response::Indexes(_) => KIND_INDEXES,
        Response::ProjectionCreated { .. } => KIND_PROJECTION_CREATED,
        Response::ProjectionDropped { .. } => KIND_PROJECTION_DROPPED,
        Response::Projections(_) => KIND_PROJECTIONS,
        Response::AuthChallenge { .. } => KIND_AUTH_CHALLENGE,
        Response::AuthOk => KIND_AUTH_OK,
        Response::Error { .. } => KIND_ERROR,
    };
    let mut args = Vec::new();
    match resp {
        Response::Pong | Response::Updated | Response::Deleted | Response::AuthOk => {}
        Response::Health(h) => {
            write_string(&mut args, &h.status);
            write_uvarint(&mut args, h.shards as u64);
            write_uvarint(&mut args, h.uptime_ms);
            write_uvarint(&mut args, h.commits);
        }
        Response::TableCreated { table_id } => write_uvarint(&mut args, *table_id),
        Response::Tables(names) => {
            write_uvarint(&mut args, names.len() as u64);
            for name in names {
                write_string(&mut args, name);
            }
        }
        Response::Inserted(ids) => {
            write_uvarint(&mut args, ids.len() as u64);
            for id in ids {
                write_id(&mut args, id);
            }
        }
        Response::Record(rec) => match rec {
            Some(r) => {
                args.push(1);
                write_id(&mut args, &r.id);
                write_fields(&mut args, &r.fields);
            }
            None => args.push(0),
        },
        Response::Page(page) => {
            write_uvarint(&mut args, page.rows.len() as u64);
            for row in &page.rows {
                write_id(&mut args, &row.id);
                write_fields(&mut args, &row.values);
            }
            write_opt_bytes(&mut args, &page.next_cursor);
            write_uvarint(&mut args, page.scanned as u64);
        }
        Response::Ready(ready) => args.push(u8::from(*ready)),
        Response::Metrics(text) | Response::Placement(text) => write_string(&mut args, text),
        Response::ProjectionLag(lags) => {
            write_uvarint(&mut args, lags.len() as u64);
            for lag in lags {
                write_string(&mut args, &lag.name);
                write_uvarint(&mut args, lag.last_applied_source_commit);
                write_uvarint(&mut args, lag.pending_changes);
                write_uvarint(&mut args, lag.failed_update_count);
                write_uvarint(&mut args, zigzag_i64(lag.last_successful_sync_micros));
            }
        }
        Response::AuthChallenge { nonce } => write_bytes(&mut args, nonce),
        Response::Error { code, message } => {
            write_uvarint(&mut args, u64::from(*code));
            write_string(&mut args, message);
        }
        Response::IndexCreated { index_id } => write_uvarint(&mut args, *index_id),
        Response::IndexDropped { dropped } => args.push(u8::from(*dropped)),
        Response::Indexes(indexes) => {
            write_uvarint(&mut args, indexes.len() as u64);
            for index in indexes {
                write_uvarint(&mut args, index.index_id);
                write_index_kind(&mut args, index.kind);
                write_columns(&mut args, &index.columns);
            }
        }
        Response::ProjectionCreated { id, rows } => {
            write_uvarint(&mut args, u64::from(*id));
            write_uvarint(&mut args, *rows);
        }
        Response::ProjectionDropped { dropped } => args.push(u8::from(*dropped)),
        Response::Projections(projections) => {
            write_uvarint(&mut args, projections.len() as u64);
            for projection in projections {
                write_uvarint(&mut args, u64::from(projection.id));
                write_string(&mut args, &projection.name);
                write_string(&mut args, &projection.state);
                write_u64_vec(&mut args, &projection.source_tables);
                write_uvarint(&mut args, projection.last_applied_source_commit);
                write_uvarint(&mut args, projection.pending_changes);
                write_uvarint(&mut args, projection.failed_update_count);
                write_uvarint(&mut args, projection.rows);
                write_uvarint(
                    &mut args,
                    zigzag_i64(projection.last_successful_sync_micros),
                );
            }
        }
    }
    frame(encode_body(kind, args))
}

/// Wrap a body in the length + CRC frame.
pub(crate) fn frame(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(&body).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// Decode a request body (version + kind + args), already CRC-checked.
fn decode_request(body: &[u8]) -> Result<Request> {
    let mut pos = 2; // skip version + kind
    let kind = body[1];
    Ok(match kind {
        KIND_PING => Request::Ping,
        KIND_HEALTH => Request::Health,
        KIND_LIST_TABLES => Request::ListTables,
        KIND_READY => Request::Ready,
        KIND_METRICS => Request::Metrics,
        KIND_PLACEMENT => Request::Placement,
        KIND_PROJECTION_LAG => Request::ProjectionLag,
        KIND_LIST_PROJECTIONS => Request::ListProjections,
        KIND_CREATE_INDEX => {
            let table = read_string(body, &mut pos)?;
            let index_id = read_uvarint(body, &mut pos).map_err(uvarint)?;
            let kind = read_index_kind(body, &mut pos)?;
            let columns = read_columns(body, &mut pos)?;
            Request::CreateIndex {
                table,
                index_id,
                kind,
                columns,
            }
        }
        KIND_DROP_INDEX => Request::DropIndex {
            table: read_string(body, &mut pos)?,
            index_id: read_uvarint(body, &mut pos).map_err(uvarint)?,
        },
        KIND_LIST_INDEXES => Request::ListIndexes {
            table: read_string(body, &mut pos)?,
        },
        KIND_CREATE_PROJECTION => {
            let table = read_string(body, &mut pos)?;
            let len = checked_len(body, &mut pos, "definition length")?;
            let definition = take(body, &mut pos, len, "definition")?.to_vec();
            let build = take_u8(body, &mut pos)? != 0;
            Request::CreateProjection {
                table,
                definition,
                build,
            }
        }
        KIND_DROP_PROJECTION => Request::DropProjection {
            name: read_string(body, &mut pos)?,
        },
        KIND_AUTH_START => Request::AuthStart,
        KIND_AUTHENTICATE => Request::Authenticate {
            user: read_string(body, &mut pos)?,
            proof: read_bytes_field(body, &mut pos)?,
        },
        KIND_CREATE_TABLE => Request::CreateTable {
            name: read_string(body, &mut pos)?,
        },
        KIND_INSERT => {
            let table = read_string(body, &mut pos)?;
            let n = checked_len(body, &mut pos, "record count")?;
            let mut records = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                records.push(read_fields(body, &mut pos)?);
            }
            Request::Insert { table, records }
        }
        KIND_GET => Request::Get {
            table: read_string(body, &mut pos)?,
            id: read_id(body, &mut pos)?,
        },
        KIND_UPDATE => Request::Update {
            table: read_string(body, &mut pos)?,
            id: read_id(body, &mut pos)?,
            fields: read_fields(body, &mut pos)?,
        },
        KIND_DELETE => Request::Delete {
            table: read_string(body, &mut pos)?,
            id: read_id(body, &mut pos)?,
        },
        KIND_QUERY => {
            let table = read_string(body, &mut pos)?;
            let n = checked_len(body, &mut pos, "predicate count")?;
            let mut predicate = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let col = read_uvarint(body, &mut pos).map_err(uvarint)? as u32;
                let op_tag = take_u8(body, &mut pos)?;
                let op =
                    CmpOp::from_tag(op_tag).ok_or(ProtocolError::Malformed { what: "cmp op" })?;
                let value = if op.has_value() {
                    match take_u8(body, &mut pos)? {
                        0 => None,
                        1 => Some(read_value(body, &mut pos)?),
                        _ => return Err(ProtocolError::Malformed { what: "value flag" }),
                    }
                } else {
                    None
                };
                predicate.push(WireCmp {
                    column: ColumnId(col),
                    op,
                    value,
                });
            }
            let s = checked_len(body, &mut pos, "sort count")?;
            let mut sort = Vec::with_capacity(s.min(1024));
            for _ in 0..s {
                let col = read_uvarint(body, &mut pos).map_err(uvarint)? as u32;
                let ascending = take_u8(body, &mut pos)? != 0;
                sort.push(WireSort {
                    column: ColumnId(col),
                    ascending,
                });
            }
            let limit = match take_u8(body, &mut pos)? {
                0 => None,
                1 => Some(read_uvarint(body, &mut pos).map_err(uvarint)? as usize),
                _ => return Err(ProtocolError::Malformed { what: "limit flag" }),
            };
            let cursor = read_opt_bytes(body, &mut pos)?;
            Request::Query {
                table,
                predicate,
                sort,
                limit,
                cursor,
            }
        }
        other => return Err(ProtocolError::UnknownKind(other)),
    })
}

/// Decode a response body (version + kind + args), already CRC-checked.
fn decode_response(body: &[u8]) -> Result<Response> {
    let mut pos = 2;
    let kind = body[1];
    Ok(match kind {
        KIND_PONG => Response::Pong,
        KIND_HEALTH_RES => Response::Health(HealthInfo {
            status: read_string(body, &mut pos)?,
            shards: read_uvarint(body, &mut pos).map_err(uvarint)? as usize,
            uptime_ms: read_uvarint(body, &mut pos).map_err(uvarint)?,
            commits: read_uvarint(body, &mut pos).map_err(uvarint)?,
        }),
        KIND_TABLE_CREATED => Response::TableCreated {
            table_id: read_uvarint(body, &mut pos).map_err(uvarint)?,
        },
        KIND_TABLES => {
            let n = checked_len(body, &mut pos, "table count")?;
            let mut names = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                names.push(read_string(body, &mut pos)?);
            }
            Response::Tables(names)
        }
        KIND_INSERTED => {
            let n = checked_len(body, &mut pos, "id count")?;
            let mut ids = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                ids.push(read_id(body, &mut pos)?);
            }
            Response::Inserted(ids)
        }
        KIND_RECORD => match take_u8(body, &mut pos)? {
            0 => Response::Record(None),
            1 => Response::Record(Some(WireRecord {
                id: read_id(body, &mut pos)?,
                fields: read_fields(body, &mut pos)?,
            })),
            _ => {
                return Err(ProtocolError::Malformed {
                    what: "record flag",
                })
            }
        },
        KIND_UPDATED => Response::Updated,
        KIND_DELETED => Response::Deleted,
        KIND_PAGE => {
            let n = checked_len(body, &mut pos, "row count")?;
            let mut rows = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let id = read_id(body, &mut pos)?;
                let values = read_fields(body, &mut pos)?;
                rows.push(WireRow { id, values });
            }
            let next_cursor = read_opt_bytes(body, &mut pos)?;
            let scanned = read_uvarint(body, &mut pos).map_err(uvarint)? as usize;
            Response::Page(WirePage {
                rows,
                next_cursor,
                scanned,
            })
        }
        KIND_READY_RES => Response::Ready(take_u8(body, &mut pos)? != 0),
        KIND_METRICS_RES => Response::Metrics(read_string(body, &mut pos)?),
        KIND_PLACEMENT_RES => Response::Placement(read_string(body, &mut pos)?),
        KIND_PROJECTION_LAG_RES => {
            let n = checked_len(body, &mut pos, "lag count")?;
            let mut lags = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                lags.push(WireLag {
                    name: read_string(body, &mut pos)?,
                    last_applied_source_commit: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    pending_changes: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    failed_update_count: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    last_successful_sync_micros: unzigzag_i64(
                        read_uvarint(body, &mut pos).map_err(uvarint)?,
                    ),
                });
            }
            Response::ProjectionLag(lags)
        }
        KIND_INDEX_CREATED => Response::IndexCreated {
            index_id: read_uvarint(body, &mut pos).map_err(uvarint)?,
        },
        KIND_INDEX_DROPPED => Response::IndexDropped {
            dropped: take_u8(body, &mut pos)? != 0,
        },
        KIND_INDEXES => {
            let n = checked_len(body, &mut pos, "index count")?;
            let mut indexes = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                indexes.push(WireIndex {
                    index_id: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    kind: read_index_kind(body, &mut pos)?,
                    columns: read_columns(body, &mut pos)?,
                });
            }
            Response::Indexes(indexes)
        }
        KIND_PROJECTION_CREATED => Response::ProjectionCreated {
            id: read_uvarint(body, &mut pos).map_err(uvarint)? as u32,
            rows: read_uvarint(body, &mut pos).map_err(uvarint)?,
        },
        KIND_PROJECTION_DROPPED => Response::ProjectionDropped {
            dropped: take_u8(body, &mut pos)? != 0,
        },
        KIND_PROJECTIONS => {
            let n = checked_len(body, &mut pos, "projection count")?;
            let mut projections = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                projections.push(WireProjection {
                    id: read_uvarint(body, &mut pos).map_err(uvarint)? as u32,
                    name: read_string(body, &mut pos)?,
                    state: read_string(body, &mut pos)?,
                    source_tables: read_u64_vec(body, &mut pos)?,
                    last_applied_source_commit: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    pending_changes: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    failed_update_count: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    rows: read_uvarint(body, &mut pos).map_err(uvarint)?,
                    last_successful_sync_micros: unzigzag_i64(
                        read_uvarint(body, &mut pos).map_err(uvarint)?,
                    ),
                });
            }
            Response::Projections(projections)
        }
        KIND_AUTH_CHALLENGE => Response::AuthChallenge {
            nonce: read_bytes_field(body, &mut pos)?,
        },
        KIND_AUTH_OK => Response::AuthOk,
        KIND_ERROR => Response::Error {
            code: read_uvarint(body, &mut pos).map_err(uvarint)? as u16,
            message: read_string(body, &mut pos)?,
        },
        other => return Err(ProtocolError::UnknownKind(other)),
    })
}

/// Write one framed message to `writer` and flush it.
pub(crate) fn write_frame<W: Write>(writer: &mut W, frame: &[u8]) -> Result<()> {
    writer.write_all(frame)?;
    writer.flush()?;
    Ok(())
}

/// Write a [`Request`] as one frame.
pub fn write_request<W: Write>(writer: &mut W, req: &Request) -> Result<()> {
    write_frame(writer, &encode_request(req))
}

/// Write a [`Response`] as one frame.
pub fn write_response<W: Write>(writer: &mut W, resp: &Response) -> Result<()> {
    write_frame(writer, &encode_response(resp))
}

/// Read one [`Request`] frame; `Ok(None)` on a clean end-of-stream (peer closed).
pub fn read_request<R: Read>(reader: &mut R) -> Result<Option<Request>> {
    match read_body_or_eof(reader)? {
        Some(body) => Ok(Some(decode_request(&body)?)),
        None => Ok(None),
    }
}

/// Read one [`Response`] frame; `Ok(None)` on a clean end-of-stream.
pub fn read_response<R: Read>(reader: &mut R) -> Result<Option<Response>> {
    match read_body_or_eof(reader)? {
        Some(body) => Ok(Some(decode_response(&body)?)),
        None => Ok(None),
    }
}

/// Like [`read_body`] but treats a clean EOF at the frame boundary as `None`.
pub(crate) fn read_body_or_eof<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>> {
    let mut header = [0u8; 8];
    let mut filled = 0;
    while filled < header.len() {
        match reader.read(&mut header[filled..]) {
            Ok(0) => {
                return if filled == 0 {
                    Ok(None) // clean peer close between frames
                } else {
                    Err(ProtocolError::Truncated {
                        what: "frame header",
                        needed: 8,
                        available: filled,
                    })
                };
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ProtocolError::Io(e)),
        }
    }
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let crc = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    if crc32(&body) != crc {
        return Err(ProtocolError::CrcMismatch);
    }
    if body.len() < 2 {
        return Err(ProtocolError::Malformed {
            what: "frame header",
        });
    }
    if body[0] != WIRE_VERSION {
        return Err(ProtocolError::UnsupportedVersion(body[0]));
    }
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use redunt_core::RecordId;
    use serde_json::json;

    fn roundtrip_request(req: Request) {
        let bytes = encode_request(&req);
        let mut cursor = std::io::Cursor::new(bytes);
        let got = read_request(&mut cursor).unwrap().unwrap();
        assert_eq!(got, req);
    }

    fn roundtrip_response(resp: Response) {
        let bytes = encode_response(&resp);
        let mut cursor = std::io::Cursor::new(bytes);
        let got = read_response(&mut cursor).unwrap().unwrap();
        assert_eq!(got, resp);
    }

    #[test]
    fn every_value_variant_roundtrips() {
        let values = vec![
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(-42),
            Value::Int(i64::MIN),
            Value::Int(i64::MAX),
            Value::Float(3.5),
            Value::Float(f64::NEG_INFINITY),
            Value::Decimal {
                scale: 4,
                unscaled: -123456,
            },
            Value::String("héllo".into()),
            Value::Bytes(vec![0, 1, 2, 255]),
            Value::Uuid(uuid::Uuid::from_bytes([7u8; 16])),
            Value::Timestamp(1_700_000_000_000_000),
            Value::Json(json!({"a": 1, "b": [true, null]})),
        ];
        for v in values {
            let mut buf = Vec::new();
            write_value(&mut buf, &v);
            let mut pos = 0;
            assert_eq!(read_value(&buf, &mut pos).unwrap(), v);
            assert_eq!(pos, buf.len());
        }
    }

    #[test]
    fn requests_roundtrip() {
        roundtrip_request(Request::Ping);
        roundtrip_request(Request::Health);
        roundtrip_request(Request::ListTables);
        roundtrip_request(Request::Ready);
        roundtrip_request(Request::Metrics);
        roundtrip_request(Request::Placement);
        roundtrip_request(Request::ProjectionLag);
        roundtrip_request(Request::ListProjections);
        roundtrip_request(Request::CreateIndex {
            table: "users".into(),
            index_id: 7,
            kind: IndexKind::Ordered,
            columns: vec![ColumnId(2), ColumnId(3)],
        });
        roundtrip_request(Request::CreateIndex {
            table: "users".into(),
            index_id: 0,
            kind: IndexKind::Hash,
            columns: vec![ColumnId(2)],
        });
        roundtrip_request(Request::DropIndex {
            table: "users".into(),
            index_id: 7,
        });
        roundtrip_request(Request::ListIndexes {
            table: "users".into(),
        });
        roundtrip_request(Request::CreateProjection {
            table: "orders".into(),
            definition: vec![1, 2, 3, 4],
            build: true,
        });
        roundtrip_request(Request::DropProjection {
            name: "order_flat".into(),
        });
        roundtrip_request(Request::CreateTable {
            name: "users".into(),
        });
        roundtrip_request(Request::Insert {
            table: "users".into(),
            records: vec![vec![(ColumnId(2), Value::Int(1))], vec![]],
        });
        roundtrip_request(Request::Get {
            table: "users".into(),
            id: RecordId::from_bytes([3u8; 16]),
        });
        roundtrip_request(Request::Update {
            table: "users".into(),
            id: RecordId::from_bytes([3u8; 16]),
            fields: vec![(ColumnId(2), Value::String("x".into()))],
        });
        roundtrip_request(Request::Delete {
            table: "users".into(),
            id: RecordId::from_bytes([3u8; 16]),
        });
        roundtrip_request(Request::Query {
            table: "users".into(),
            predicate: vec![
                WireCmp {
                    column: ColumnId(2),
                    op: CmpOp::Eq,
                    value: Some(Value::Int(7)),
                },
                WireCmp {
                    column: ColumnId(3),
                    op: CmpOp::IsNotNull,
                    value: None,
                },
            ],
            sort: vec![
                WireSort {
                    column: ColumnId(2),
                    ascending: true,
                },
                WireSort {
                    column: ColumnId(3),
                    ascending: false,
                },
            ],
            limit: Some(25),
            cursor: Some(vec![1, 2, 3]),
        });
    }

    #[test]
    fn responses_roundtrip() {
        roundtrip_response(Response::Pong);
        roundtrip_response(Response::Health(HealthInfo {
            status: "ok".into(),
            shards: 4,
            uptime_ms: 1234,
            commits: 99,
        }));
        roundtrip_response(Response::TableCreated { table_id: 42 });
        roundtrip_response(Response::Tables(vec!["a".into(), "b".into()]));
        roundtrip_response(Response::Inserted(vec![RecordId::from_bytes([1u8; 16])]));
        roundtrip_response(Response::Record(None));
        roundtrip_response(Response::Record(Some(WireRecord {
            id: RecordId::from_bytes([2u8; 16]),
            fields: vec![(ColumnId(2), Value::Int(5))],
        })));
        roundtrip_response(Response::Updated);
        roundtrip_response(Response::Deleted);
        roundtrip_response(Response::Page(WirePage {
            rows: vec![WireRow {
                id: RecordId::from_bytes([4u8; 16]),
                values: vec![(ColumnId(2), Value::Null)],
            }],
            next_cursor: None,
            scanned: 3,
        }));
        roundtrip_response(Response::Error {
            code: ErrorCode::NotFound as u16,
            message: "gone".into(),
        });
        roundtrip_response(Response::Ready(true));
        roundtrip_response(Response::Ready(false));
        roundtrip_response(Response::Metrics("# TYPE x counter\nx 1\n".into()));
        roundtrip_response(Response::Placement(
            "shards: 2\ntable t -> shard 1\n".into(),
        ));
        roundtrip_response(Response::ProjectionLag(vec![]));
        roundtrip_response(Response::ProjectionLag(vec![WireLag {
            name: "p".into(),
            last_applied_source_commit: 9,
            pending_changes: 2,
            failed_update_count: 1,
            last_successful_sync_micros: -5,
        }]));
        roundtrip_response(Response::IndexCreated { index_id: 7 });
        roundtrip_response(Response::IndexDropped { dropped: true });
        roundtrip_response(Response::IndexDropped { dropped: false });
        roundtrip_response(Response::Indexes(vec![]));
        roundtrip_response(Response::Indexes(vec![WireIndex {
            index_id: 3,
            kind: IndexKind::Ordered,
            columns: vec![ColumnId(2), ColumnId(4)],
        }]));
        roundtrip_response(Response::ProjectionCreated { id: 5, rows: 42 });
        roundtrip_response(Response::ProjectionDropped { dropped: true });
        roundtrip_response(Response::Projections(vec![]));
        roundtrip_response(Response::Projections(vec![WireProjection {
            id: 5,
            name: "order_flat".into(),
            state: "READY".into(),
            source_tables: vec![10, 20],
            last_applied_source_commit: 100,
            pending_changes: 0,
            failed_update_count: 0,
            rows: 42,
            last_successful_sync_micros: -5,
        }]));
        roundtrip_response(Response::AuthChallenge {
            nonce: vec![0u8; 32],
        });
        roundtrip_response(Response::AuthOk);
    }

    #[test]
    fn auth_requests_roundtrip() {
        roundtrip_request(Request::AuthStart);
        roundtrip_request(Request::Authenticate {
            user: "alice".into(),
            proof: vec![7u8; 32],
        });
        roundtrip_request(Request::Authenticate {
            user: "bob".into(),
            proof: Vec::new(),
        });
    }

    #[test]
    fn corrupted_body_is_rejected() {
        let mut bytes = encode_request(&Request::Ping);
        // Flip a byte in the body (after the 8-byte header) to break the CRC.
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let mut cursor = std::io::Cursor::new(bytes);
        assert!(matches!(
            read_request(&mut cursor),
            Err(ProtocolError::CrcMismatch)
        ));
    }

    #[test]
    fn oversized_length_is_rejected() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(u32::MAX).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let mut cursor = std::io::Cursor::new(bytes);
        assert!(matches!(
            read_request(&mut cursor),
            Err(ProtocolError::FrameTooLarge(_))
        ));
    }

    #[test]
    fn clean_eof_yields_none() {
        let empty: Vec<u8> = Vec::new();
        let mut cursor = std::io::Cursor::new(empty);
        assert_eq!(read_request(&mut cursor).unwrap(), None);
    }
}
