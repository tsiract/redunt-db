//! The ReduntDB write-ahead log: a versioned, length-prefixed, CRC-protected
//! frame log (ADR-005 TXN-2 / TXN-3; `transaction-model.md` §3; `recovery.md` §3–§4).
//!
//! # On-disk format (v1)
//!
//! ```text
//! file  := magic(8) || version(u16 le) || reserved(6) || frame*
//! frame := payload_len(u32 le) || crc32(payload) (u32 le) || payload
//! payload := record_type(u8) || body
//! ```
//!
//! `magic` is the ASCII bytes `RDUNTWAL`. The header is a fixed 16 bytes so a
//! reader can reject a foreign or version-mismatched file before trusting any
//! frame. Every frame is self-describing: its declared `payload_len` and the
//! CRC32 of the payload let a reader decide, byte-for-byte, whether the frame is
//! intact. Nothing is parsed optimistically.
//!
//! # Records
//!
//! A transaction is a contiguous run of frames: `Begin`, zero or more
//! `Put`/`Delete`, then exactly one `Commit` (the **commit marker**) or `Abort`.
//! The presence of a `Commit` frame is the sole authority that a transaction is
//! durable — recovery re-applies a transaction's mutations **iff** its `Commit`
//! frame was seen. `Checkpoint` marks a log-compaction boundary.
//!
//! # Torn tail vs. mid-log corruption
//!
//! A crash can leave a partially written final frame. Recovery distinguishes:
//!
//! - **Torn tail** — the last frame is incomplete (a header without its payload,
//!   or a payload whose CRC does not match while *no valid frame follows* it).
//!   It is discarded and the log is truncated to the last intact boundary. It was
//!   never acknowledged as committed, so dropping it is correct.
//! - **Mid-log corruption** — a frame fails its CRC check but *a valid frame
//!   follows it* within a bounded resync window. This is not a crash artifact and
//!   must not be silently truncated; it is a hard [`TxError::WalCorrupt`].
//!
//! `Checkpoint` never rewrites a log in place (which could destroy the record of
//! the last durable commit timestamp if it were interrupted); it atomically
//! replaces the file with a fresh one that opens with a single `Checkpoint` frame.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use redunt_core::codec::{read_bytes, read_uvarint, write_uvarint};

use crate::error::{Result, TxError};

/// WAL file magic: the ASCII bytes `RDUNTWAL`.
pub const WAL_MAGIC: &[u8; 8] = b"RDUNTWAL";
/// The WAL format version this build reads and writes.
pub const WAL_FORMAT_VERSION: u16 = 1;
/// Fixed header length: `magic(8) + version(2) + reserved(6)`.
pub const WAL_HEADER_LEN: usize = 16;
/// Fixed frame-header length: `payload_len(4) + crc32(4)`.
pub const FRAME_HEADER_LEN: usize = 8;
/// Hard ceiling on a single frame payload. A declared length above this is never
/// a real record; it is treated as a torn/implausible tail rather than trusted.
pub const MAX_FRAME_PAYLOAD: usize = 64 * 1024 * 1024;
/// How far forward recovery scans for a valid frame to tell a torn tail from a
/// genuine mid-log hole. Bounded so a corrupt log cannot trigger unbounded work.
const MAX_RESYNC_SCAN: usize = 1 << 20;

const T_BEGIN: u8 = 0x01;
const T_PUT: u8 = 0x02;
const T_DELETE: u8 = 0x03;
const T_COMMIT: u8 = 0x04;
const T_ABORT: u8 = 0x05;
const T_CHECKPOINT: u8 = 0x06;

/// One logical write-ahead-log record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalRecord {
    /// A transaction has started; allocates nothing durable yet.
    Begin {
        /// Transaction identifier (monotonic, unique for the process lifetime).
        tx_id: u64,
    },
    /// A committed-or-pending physical key insertion.
    Put {
        /// Owning transaction.
        tx_id: u64,
        /// Physical storage key (e.g. an MVCC version key).
        key: Vec<u8>,
        /// Encoded value (e.g. a format-v1 record).
        value: Vec<u8>,
    },
    /// A committed-or-pending physical key removal.
    Delete {
        /// Owning transaction.
        tx_id: u64,
        /// Physical storage key to remove.
        key: Vec<u8>,
    },
    /// The commit marker: this transaction's mutations are durable.
    Commit {
        /// Owning transaction.
        tx_id: u64,
        /// The MVCC commit timestamp assigned to this transaction's versions.
        commit_ts: u64,
    },
    /// An explicit abort (mutations, if any, must never be applied).
    Abort {
        /// Owning transaction.
        tx_id: u64,
    },
    /// A log-compaction boundary: everything at or before `base_ts` is durable in
    /// the storage engine and need not be replayed.
    Checkpoint {
        /// Highest commit timestamp already reflected in the storage engine.
        base_ts: u64,
    },
}

/// The result of scanning a log: intact records plus what was discarded.
#[derive(Clone, Debug, Default)]
pub struct ReplayOutcome {
    /// Records in file order, intact frames only.
    pub records: Vec<WalRecord>,
    /// Bytes discarded from the tail as a torn/incomplete frame (0 when clean).
    pub truncated_bytes: u64,
    /// Offset just past the last intact frame (where appends resume).
    pub last_valid_end: u64,
    /// The format version read from the header.
    pub format_version: u16,
    /// Log offset just past the last `Checkpoint` frame — the LSN redo replay
    /// begins at (`recovery.md` §8 `recovery.checkpoint_lsn`). It is
    /// [`WAL_HEADER_LEN`] when the log carries no checkpoint frame (never
    /// compacted), so redo begins at the log start. This is the **byte offset**
    /// where replay starts, not the checkpoint's commit-timestamp horizon.
    pub checkpoint_lsn: u64,
    /// Intact redo frames at or after [`ReplayOutcome::checkpoint_lsn`]
    /// (`recovery.md` §8 `recovery.frames_replayed`). Frames at or before a
    /// checkpoint are already durable in the substrate and are not counted.
    pub frames_replayed: u64,
}

impl ReplayOutcome {
    /// An empty outcome for a freshly created log at `version`.
    fn fresh(version: u16) -> Self {
        ReplayOutcome {
            records: Vec::new(),
            truncated_bytes: 0,
            last_valid_end: WAL_HEADER_LEN as u64,
            format_version: version,
            checkpoint_lsn: WAL_HEADER_LEN as u64,
            frames_replayed: 0,
        }
    }

    /// Bytes of WAL replayed from the last checkpoint
    /// (`recovery.md` §8 `recovery.wal_bytes_replayed`): the intact span from
    /// [`ReplayOutcome::checkpoint_lsn`] to the last intact frame boundary.
    pub fn wal_bytes_replayed(&self) -> u64 {
        self.last_valid_end.saturating_sub(self.checkpoint_lsn)
    }
}

/// Serialize the fixed WAL file header.
pub fn encode_header() -> [u8; WAL_HEADER_LEN] {
    let mut header = [0u8; WAL_HEADER_LEN];
    header[..8].copy_from_slice(WAL_MAGIC);
    header[8..10].copy_from_slice(&WAL_FORMAT_VERSION.to_le_bytes());
    // bytes 10..16 remain zero (reserved).
    header
}

fn write_len_prefixed(buf: &mut Vec<u8>, bytes: &[u8]) {
    write_uvarint(buf, bytes.len() as u64);
    buf.extend_from_slice(bytes);
}

/// Encode a record's payload: `record_type(u8) || body`.
fn encode_payload(record: &WalRecord) -> Vec<u8> {
    let mut buf = Vec::new();
    match record {
        WalRecord::Begin { tx_id } => {
            buf.push(T_BEGIN);
            write_uvarint(&mut buf, *tx_id);
        }
        WalRecord::Put { tx_id, key, value } => {
            buf.push(T_PUT);
            write_uvarint(&mut buf, *tx_id);
            write_len_prefixed(&mut buf, key);
            write_len_prefixed(&mut buf, value);
        }
        WalRecord::Delete { tx_id, key } => {
            buf.push(T_DELETE);
            write_uvarint(&mut buf, *tx_id);
            write_len_prefixed(&mut buf, key);
        }
        WalRecord::Commit { tx_id, commit_ts } => {
            buf.push(T_COMMIT);
            write_uvarint(&mut buf, *tx_id);
            write_uvarint(&mut buf, *commit_ts);
        }
        WalRecord::Abort { tx_id } => {
            buf.push(T_ABORT);
            write_uvarint(&mut buf, *tx_id);
        }
        WalRecord::Checkpoint { base_ts } => {
            buf.push(T_CHECKPOINT);
            write_uvarint(&mut buf, *base_ts);
        }
    }
    buf
}

/// Decode a payload produced by [`encode_payload`].
fn decode_payload(payload: &[u8]) -> Result<WalRecord> {
    let mut pos = 0usize;
    let tag = *payload
        .first()
        .ok_or_else(|| TxError::WalMalformed("empty payload".into()))?;
    pos += 1;
    let malformed = |e: redunt_core::Error| TxError::WalMalformed(e.to_string());
    match tag {
        T_BEGIN => {
            let tx_id = read_uvarint(payload, &mut pos).map_err(malformed)?;
            Ok(WalRecord::Begin { tx_id })
        }
        T_PUT => {
            let tx_id = read_uvarint(payload, &mut pos).map_err(malformed)?;
            let key = read_var_bytes(payload, &mut pos)?;
            let value = read_var_bytes(payload, &mut pos)?;
            Ok(WalRecord::Put { tx_id, key, value })
        }
        T_DELETE => {
            let tx_id = read_uvarint(payload, &mut pos).map_err(malformed)?;
            let key = read_var_bytes(payload, &mut pos)?;
            Ok(WalRecord::Delete { tx_id, key })
        }
        T_COMMIT => {
            let tx_id = read_uvarint(payload, &mut pos).map_err(malformed)?;
            let commit_ts = read_uvarint(payload, &mut pos).map_err(malformed)?;
            Ok(WalRecord::Commit { tx_id, commit_ts })
        }
        T_ABORT => {
            let tx_id = read_uvarint(payload, &mut pos).map_err(malformed)?;
            Ok(WalRecord::Abort { tx_id })
        }
        T_CHECKPOINT => {
            let base_ts = read_uvarint(payload, &mut pos).map_err(malformed)?;
            Ok(WalRecord::Checkpoint { base_ts })
        }
        other => Err(TxError::WalMalformed(format!(
            "unknown record type 0x{other:02x}"
        ))),
    }
}

fn read_var_bytes(payload: &[u8], pos: &mut usize) -> Result<Vec<u8>> {
    let len =
        read_uvarint(payload, pos).map_err(|e| TxError::WalMalformed(e.to_string()))? as usize;
    let bytes = read_bytes(payload, pos, len).map_err(|e| TxError::WalMalformed(e.to_string()))?;
    Ok(bytes.to_vec())
}

/// Encode one complete frame: `payload_len(u32 le) || crc32(payload)(u32 le) || payload`.
pub fn encode_frame(record: &WalRecord) -> Vec<u8> {
    let payload = encode_payload(record);
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

/// Scan a log image into intact records, applying the torn-tail / mid-log rule.
///
/// Pure (no IO) so it is exhaustively unit-testable. Returns
/// [`TxError::WalCorrupt`] for a genuine mid-log hole, [`TxError::WalVersion`] for
/// an unsupported header version, and an [`ReplayOutcome`] (possibly with a
/// discarded torn tail) otherwise.
pub fn parse_log(bytes: &[u8]) -> Result<ReplayOutcome> {
    if bytes.len() < WAL_HEADER_LEN {
        // Nothing but (possibly) a partial header: treat the whole file as a torn
        // tail; the caller rewrites a clean header.
        return Ok(ReplayOutcome {
            records: Vec::new(),
            truncated_bytes: bytes.len() as u64,
            last_valid_end: 0,
            format_version: WAL_FORMAT_VERSION,
            checkpoint_lsn: WAL_HEADER_LEN as u64,
            frames_replayed: 0,
        });
    }
    if &bytes[..8] != WAL_MAGIC {
        return Err(TxError::WalBadMagic);
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != WAL_FORMAT_VERSION {
        return Err(TxError::WalVersion(version));
    }

    let mut outcome = ReplayOutcome {
        records: Vec::new(),
        truncated_bytes: 0,
        last_valid_end: WAL_HEADER_LEN as u64,
        format_version: version,
        checkpoint_lsn: WAL_HEADER_LEN as u64,
        frames_replayed: 0,
    };
    let mut pos = WAL_HEADER_LEN;
    while pos < bytes.len() {
        let remaining = bytes.len() - pos;
        if remaining < FRAME_HEADER_LEN {
            // A header that was only partially written: torn tail.
            outcome.truncated_bytes = remaining as u64;
            break;
        }
        let len = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let crc = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]);
        if len > MAX_FRAME_PAYLOAD {
            // An impossible length is a torn/implausible tail, never trusted.
            outcome.truncated_bytes = remaining as u64;
            break;
        }
        if remaining - FRAME_HEADER_LEN < len {
            // Declared payload not fully present: torn tail.
            outcome.truncated_bytes = remaining as u64;
            break;
        }
        let payload_start = pos + FRAME_HEADER_LEN;
        let payload = &bytes[payload_start..payload_start + len];
        if crc32fast::hash(payload) != crc {
            // Integrity failure. If a *valid* frame follows within the resync
            // window this is a mid-log hole (hard error); otherwise it is the torn
            // tail of a crash and is discarded.
            if has_valid_frame_after(bytes, payload_start + 1) {
                return Err(TxError::WalCorrupt {
                    offset: pos as u64,
                    reason: "crc mismatch with a valid frame following".into(),
                });
            }
            outcome.truncated_bytes = remaining as u64;
            break;
        }
        let record = decode_payload(payload)?;
        match &record {
            WalRecord::Checkpoint { .. } => {
                // Everything at or before this frame is durable in the substrate
                // (it was compacted), so redo begins after it and the frames
                // before it are not counted as replayed.
                outcome.checkpoint_lsn = (payload_start + len) as u64;
                outcome.frames_replayed = 0;
            }
            _ => outcome.frames_replayed += 1,
        }
        outcome.records.push(record);
        pos = payload_start + len;
        outcome.last_valid_end = pos as u64;
    }
    Ok(outcome)
}

/// Search a bounded window for a fully valid frame, used to distinguish a torn
/// tail from a genuine mid-log corruption.
fn has_valid_frame_after(bytes: &[u8], from: usize) -> bool {
    let limit = bytes.len().saturating_sub(FRAME_HEADER_LEN);
    let scan_end = (from + MAX_RESYNC_SCAN).min(limit);
    for start in from..scan_end {
        let len = u32::from_le_bytes([
            bytes[start],
            bytes[start + 1],
            bytes[start + 2],
            bytes[start + 3],
        ]) as usize;
        if len == 0 || len > MAX_FRAME_PAYLOAD {
            continue;
        }
        let payload_start = start + FRAME_HEADER_LEN;
        let Some(payload_end) = payload_start.checked_add(len) else {
            continue;
        };
        if payload_end > bytes.len() {
            continue;
        }
        let crc = u32::from_le_bytes([
            bytes[start + 4],
            bytes[start + 5],
            bytes[start + 6],
            bytes[start + 7],
        ]);
        if crc32fast::hash(&bytes[payload_start..payload_end]) == crc
            && decode_payload(&bytes[payload_start..payload_end]).is_ok()
        {
            return true;
        }
    }
    false
}

/// An open, append-only write-ahead log bound to a file.
pub struct Wal {
    file: File,
    path: PathBuf,
    /// Current append offset (== file length).
    offset: u64,
}

impl Wal {
    /// Open (creating if absent) the log at `path` and scan it.
    ///
    /// A torn tail is physically truncated so subsequent appends sit at the last
    /// intact boundary; a mid-log corruption is returned as an error and the file
    /// is left untouched for inspection.
    pub fn open(path: impl AsRef<Path>) -> Result<(Wal, ReplayOutcome)> {
        let path = path.as_ref().to_path_buf();
        let existed = path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        if !existed {
            sync_dir(&path)?;
        }

        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;

        if bytes.len() < WAL_HEADER_LEN {
            // Empty or header-less fragment: (re)write a clean header.
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&encode_header())?;
            file.sync_all()?;
            return Ok((
                Wal {
                    file,
                    path,
                    offset: WAL_HEADER_LEN as u64,
                },
                ReplayOutcome::fresh(WAL_FORMAT_VERSION),
            ));
        }

        let outcome = parse_log(&bytes)?;
        if outcome.last_valid_end as usize != bytes.len() {
            file.set_len(outcome.last_valid_end)?;
            file.sync_all()?;
        }
        file.seek(SeekFrom::End(0))?;
        let offset = outcome.last_valid_end;
        Ok((Wal { file, path, offset }, outcome))
    }

    /// Append records without forcing durability (call [`Wal::sync`] after).
    pub fn append_frames(&mut self, records: &[WalRecord]) -> Result<()> {
        for record in records {
            let frame = encode_frame(record);
            self.file.write_all(&frame)?;
            self.offset += frame.len() as u64;
        }
        Ok(())
    }

    /// Force the WAL to the durability boundary (`fsync`).
    pub fn sync(&mut self) -> Result<()> {
        self.file.sync_all()?;
        Ok(())
    }

    /// The current append offset / logical length.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The backing path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Compact the log: atomically replace it with a fresh header plus one
    /// `Checkpoint { base_ts }` frame. Crash-safe: the replacement is a
    /// `fsync`ed temp file renamed over the original, so recovery sees either the
    /// old log or the new checkpointed log, never a half-written one.
    pub fn rotate(&mut self, base_ts: u64) -> Result<()> {
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".rotate");
        let tmp = PathBuf::from(tmp);
        {
            let mut file = File::create(&tmp)?;
            file.write_all(&encode_header())?;
            file.write_all(&encode_frame(&WalRecord::Checkpoint { base_ts }))?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        sync_dir(&self.path)?;
        self.file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        self.file.seek(SeekFrom::End(0))?;
        self.offset = self.file.metadata()?.len();
        Ok(())
    }
}

/// `fsync` a path's parent directory so a newly created/renamed file entry is
/// durable. Best-effort: platforms without directory handles simply skip it.
fn sync_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                dir.sync_all()?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_records() -> Vec<WalRecord> {
        vec![
            WalRecord::Begin { tx_id: 7 },
            WalRecord::Put {
                tx_id: 7,
                key: vec![0x01, 0xaa, 0xbb],
                value: vec![9, 8, 7, 6],
            },
            WalRecord::Delete {
                tx_id: 7,
                key: vec![0x01, 0xcc],
            },
            WalRecord::Commit {
                tx_id: 7,
                commit_ts: 42,
            },
            WalRecord::Checkpoint { base_ts: 41 },
        ]
    }

    #[test]
    fn record_encode_decode_roundtrip() {
        for record in sample_records() {
            let payload = encode_payload(&record);
            assert_eq!(decode_payload(&payload).unwrap(), record);
        }
    }

    fn log_of(records: &[WalRecord]) -> Vec<u8> {
        let mut bytes = encode_header().to_vec();
        for r in records {
            bytes.extend_from_slice(&encode_frame(r));
        }
        bytes
    }

    #[test]
    fn parse_clean_log() {
        let records = sample_records();
        let outcome = parse_log(&log_of(&records)).unwrap();
        assert_eq!(outcome.records, records);
        assert_eq!(outcome.truncated_bytes, 0);
    }

    #[test]
    fn torn_payload_is_truncated() {
        let mut bytes = log_of(&sample_records());
        // Chop the last frame mid-payload.
        bytes.truncate(bytes.len() - 3);
        let outcome = parse_log(&bytes).unwrap();
        assert_eq!(outcome.records.len(), 4, "the commit frame survives");
        assert!(outcome.truncated_bytes > 0);
    }

    #[test]
    fn torn_header_is_truncated() {
        let mut bytes = log_of(&sample_records());
        bytes.extend_from_slice(&[0x01, 0x02, 0x03]); // < FRAME_HEADER_LEN
        let outcome = parse_log(&bytes).unwrap();
        assert_eq!(outcome.records.len(), 5);
        assert_eq!(outcome.truncated_bytes, 3);
    }

    #[test]
    fn impossible_length_is_treated_as_torn_tail() {
        let mut bytes = encode_header().to_vec();
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let outcome = parse_log(&bytes).unwrap();
        assert!(outcome.records.is_empty());
        assert_eq!(outcome.truncated_bytes, 8);
    }

    #[test]
    fn mid_log_crc_corruption_is_a_hard_error() {
        let records = sample_records();
        let mut bytes = log_of(&records);
        // Flip a byte inside the *first* frame's payload; later frames stay valid.
        let first_payload = WAL_HEADER_LEN + FRAME_HEADER_LEN;
        bytes[first_payload] ^= 0xff;
        assert!(matches!(parse_log(&bytes), Err(TxError::WalCorrupt { .. })));
    }

    #[test]
    fn tail_crc_corruption_is_truncated_not_fatal() {
        let records = sample_records();
        let mut bytes = log_of(&records);
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff; // corrupt the final (checkpoint) frame only
        let outcome = parse_log(&bytes).unwrap();
        assert_eq!(outcome.records.len(), 4);
        assert!(outcome.truncated_bytes > 0);
    }

    #[test]
    fn replay_metrics_reflect_last_checkpoint() {
        // No checkpoint frame: replay starts at the header and every frame counts.
        let records = vec![
            WalRecord::Begin { tx_id: 1 },
            WalRecord::Put {
                tx_id: 1,
                key: vec![1],
                value: vec![2],
            },
            WalRecord::Commit {
                tx_id: 1,
                commit_ts: 9,
            },
        ];
        let bytes = log_of(&records);
        let outcome = parse_log(&bytes).unwrap();
        assert_eq!(outcome.checkpoint_lsn, WAL_HEADER_LEN as u64);
        assert_eq!(outcome.frames_replayed, 3);
        assert_eq!(
            outcome.wal_bytes_replayed(),
            bytes.len() as u64 - WAL_HEADER_LEN as u64
        );

        // A rotated log is a header plus one `Checkpoint` frame: redo is empty and
        // the checkpoint LSN sits just past that frame.
        let mut rotated = encode_header().to_vec();
        let checkpoint = encode_frame(&WalRecord::Checkpoint { base_ts: 41 });
        rotated.extend_from_slice(&checkpoint);
        let outcome = parse_log(&rotated).unwrap();
        assert_eq!(outcome.frames_replayed, 0);
        assert_eq!(outcome.checkpoint_lsn as usize, rotated.len());
        assert_eq!(outcome.wal_bytes_replayed(), 0);

        // A checkpoint followed by new frames: only the frames after it are replayed.
        let mut with_tail = rotated.clone();
        with_tail.extend_from_slice(&encode_frame(&WalRecord::Begin { tx_id: 2 }));
        let outcome = parse_log(&with_tail).unwrap();
        assert_eq!(outcome.frames_replayed, 1);
        assert_eq!(
            outcome.checkpoint_lsn as usize,
            WAL_HEADER_LEN + checkpoint.len()
        );
        assert_eq!(
            outcome.wal_bytes_replayed(),
            with_tail.len() as u64 - (WAL_HEADER_LEN + checkpoint.len()) as u64
        );
    }

    #[test]
    fn bad_magic_is_rejected() {
        let mut bytes = log_of(&sample_records());
        bytes[0] = b'X';
        assert!(matches!(parse_log(&bytes), Err(TxError::WalBadMagic)));
    }

    #[test]
    fn wrong_version_is_rejected() {
        let mut bytes = log_of(&sample_records());
        bytes[8] = 0x63;
        assert!(matches!(parse_log(&bytes), Err(TxError::WalVersion(0x63))));
    }

    #[test]
    fn open_truncates_torn_tail_and_appends_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.wal");
        // Write a log with a torn tail directly.
        let mut bytes = log_of(&sample_records());
        bytes.extend_from_slice(&encode_frame(&WalRecord::Abort { tx_id: 99 }));
        bytes.truncate(bytes.len() - 5);
        std::fs::write(&path, &bytes).unwrap();

        let (mut wal, outcome) = Wal::open(&path).unwrap();
        assert_eq!(outcome.records.len(), 5);
        assert!(outcome.truncated_bytes > 0);

        // The file has been truncated to the last intact boundary and appends work.
        wal.append_frames(&[WalRecord::Begin { tx_id: 100 }])
            .unwrap();
        wal.sync().unwrap();
        let (_, again) = Wal::open(&path).unwrap();
        assert_eq!(again.records.last(), Some(&WalRecord::Begin { tx_id: 100 }));
    }

    #[test]
    fn rotate_replaces_with_checkpoint_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.wal");
        let (mut wal, _) = Wal::open(&path).unwrap();
        wal.append_frames(&[WalRecord::Commit {
            tx_id: 1,
            commit_ts: 5,
        }])
        .unwrap();
        wal.sync().unwrap();
        wal.rotate(5).unwrap();

        let (_, outcome) = Wal::open(&path).unwrap();
        assert_eq!(outcome.records, vec![WalRecord::Checkpoint { base_ts: 5 }]);
    }
}
