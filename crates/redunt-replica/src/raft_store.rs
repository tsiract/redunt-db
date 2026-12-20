//! The durable Raft storage backend (P2.1.2; [`phase-2-raft-persistence.md`] §3).
//!
//! [`RaftStore`] is a real, crash-safe implementation of the `etcd-io/raft`
//! [`Storage`] trait. It replaces `raft::storage::MemStorage` on the durable
//! path: the Raft log, the hard state (`term`/`vote`/`commit`), the applied
//! watermark, the group membership, and the snapshot (metadata + payload) all
//! live on disk, so a restarted node keeps its term, its vote, and its log
//! instead of forgetting that a write happened.
//!
//! ## Layout (one directory per replica)
//!
//! ```text
//! <dir>/raft.log       append-only framed entries (the replicated log)
//! <dir>/raft.state     atomically-rewritten hard state (term, vote, commit,
//!                      applied, ConfState), CRC32-guarded
//! <dir>/raft.snapshot  atomically-rewritten snapshot (metadata + payload),
//!                      CRC32-guarded
//! ```
//!
//! ## Durability rules this module implements
//!
//! * **Every mutation is synchronous and returns a `Result`.** `append`, the hard
//!   state, the commit/applied watermarks, the conf state, and snapshot installs
//!   are `fsync`ed before they return. A caller that gets `Ok` may treat the
//!   write as durable on the local device; a caller that gets `Err` must not
//!   `advance` the `Ready`.
//! * **The Raft log is append-only except for conflict truncation and
//!   compaction**, both of which keep the file at a frame boundary.
//! * **`raft.state` and `raft.snapshot` are rewritten atomically** (`write …tmp`
//!   → `fsync` → `rename` → `fsync(dir)`), so an interrupted write leaves the
//!   previous version intact, never a half-state. A missing `raft.state` on a
//!   previously-initialized store is therefore impossible in normal operation;
//!   if it does appear, the log alone is still recoverable (§3.6).
//! * **A torn tail is truncated; a mid-log hole is a hard error.** The rule is
//!   the same one the database WAL applies, reached independently here because it
//!   is the correct rule for any CRC-framed append-only file — never a silent
//!   truncation of committed data.
//!
//! ## What is *not* here
//!
//! The replicated **state machine** is not stored in this file. It is derived —
//! `apply(snapshot.payload @ snapshot.index)` then `replay(entries (index, commit])`
//! (§3.3). [`RaftStore`] persists the raw ingredients of that derivation (the log
//! prefix, the snapshot, and the applied watermark); the group rebuilds the state
//! machine from them on restart. Snapshot payloads are whatever the driver hands
//! the store; on the current path that is the feasibility command map, and
//! substituting the real engine is a later, mechanical change (§6).
//!
//! [`phase-2-raft-persistence.md`]: ../../../docs/plans/architecture/phase-2-raft-persistence.md

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use protobuf::Message as PbMessage;
use raft::prelude::*;
use raft::storage::{GetEntriesContext, MemStorage, RaftState, Storage};
use raft::{Error as RaftError, StorageError};

use redunt_core::codec::{read_bytes, read_uvarint, write_uvarint};
use redunt_core::fault::{self, FaultPoint};
use redunt_partition::VpId;

use crate::error::{Error, Result};

/// Log file magic: 8 bytes, checked before any frame is trusted.
const LOG_MAGIC: &[u8; 8] = b"RDUNTRFT";
/// State file magic.
const STATE_MAGIC: &[u8; 8] = b"RDUNTRST";
/// On-disk format versions. A mismatch is a hard error, never a guess.
const LOG_FORMAT_VERSION: u32 = 1;
const STATE_FORMAT_VERSION: u32 = 1;
/// `magic(8) || version(u32 le) || reserved(4)`.
const LOG_HEADER_LEN: usize = 16;
/// `payload_len(u32 le) || crc32(payload)(u32 le)`.
const FRAME_HEADER_LEN: usize = 8;
/// Largest frame payload we will ever trust; a larger declared length is a
/// torn/implausible tail.
const MAX_FRAME_PAYLOAD: usize = 64 * 1024 * 1024;
/// Bounded forward scan used to tell a torn tail from a mid-log hole.
const MAX_RESYNC_SCAN: usize = 1 << 20;

/// The metadata of one retained log entry. The entry *payload* is read from the
/// file on demand, so memory scales with the entry *count*, not the log size.
/// The entry *type* is not cached: the payload is self-describing and decoded in
/// full on read.
#[derive(Debug, Clone, Copy)]
struct EntryMeta {
    index: u64,
    term: u64,
    /// Offset of the payload (just past the 8-byte frame header).
    offset: u64,
    /// Length of the payload.
    len: u32,
}

/// What recovery had to do to bring a store back to a consistent state. Surfaced
/// so a clamp is never silent (`phase-2-raft-persistence.md` §3.3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// The first index the store retains (`snapshot.index + 1`, or the first
    /// surviving entry).
    pub first_index: u64,
    /// The last durable log index.
    pub last_index: u64,
    /// The recovered commit index (already clamped to the durable log).
    pub commit: u64,
    /// The recovered applied watermark (already clamped to `commit`).
    pub applied: u64,
    /// Bytes of an incomplete trailing frame that were discarded.
    pub torn_tail_bytes: u64,
    /// Whether `commit` was clamped down to the durable last log index.
    pub commit_clamped: bool,
    /// Whether `applied` was clamped down to the commit index.
    pub applied_clamped: bool,
    /// The index of the recovered snapshot (`0` if none).
    pub snapshot_index: u64,
    /// Whether a durable snapshot file was present.
    pub snapshot_present: bool,
    /// The number of log entries recovered.
    pub entries_recovered: u64,
}

impl RecoveryReport {
    /// Whether recovery changed the persisted values (a non-silent clamp).
    pub fn was_clamped(&self) -> bool {
        self.commit_clamped || self.applied_clamped
    }
}

/// A durable, crash-safe `Storage` for one replica of one partition.
///
/// Cheap to clone: clones share the same on-disk state through an `Arc<Mutex<_>>`
/// (a `Storage` value is a handle, not the state itself).
#[derive(Clone)]
pub struct RaftStore {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    dir: PathBuf,
    log_path: PathBuf,
    log_file: File,
    /// Current file length (== append offset).
    log_len: u64,
    /// Metadata for every retained entry, contiguous and ascending by index.
    meta: Vec<EntryMeta>,
    // --- durable hard state ------------------------------------------------
    term: u64,
    vote: u64,
    commit: u64,
    applied: u64,
    conf_state: ConfState,
    // --- durable snapshot --------------------------------------------------
    snapshot: Option<Snapshot>,
}

// --- public API -------------------------------------------------------------

impl RaftStore {
    /// Open (creating if absent) the replica store rooted at `dir`.
    ///
    /// If the store is **fresh** its membership is seeded from `bootstrap_conf`
    /// (an empty `ConfState` leaves it uninitialized, so the node joins by
    /// catching up with the leader, as `MemStorage::new()` does). If the store is
    /// **initialized**, the durable `ConfState` wins — a committed membership
    /// change is never rolled back by a stale configuration (§3.7).
    ///
    /// Recovery truncates a torn tail, rejects a mid-log hole, and clamps
    /// `commit`/`applied`; every adjustment is reported in the [`RecoveryReport`].
    pub fn open(
        dir: impl AsRef<Path>,
        bootstrap_conf: &ConfState,
    ) -> Result<(Self, RecoveryReport)> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(Error::StoreIo)?;
        sync_dir(&dir)?;

        let log_path = dir.join("raft.log");
        let (log_file, log_len, meta, torn_tail_bytes) = open_log(&log_path)?;

        let state_path = dir.join("raft.state");
        let durable_state = load_state(&state_path)?;
        let snapshot = load_snapshot(&dir.join("raft.snapshot"))?;

        let mut inner = Inner {
            dir,
            log_path,
            log_file,
            log_len,
            meta,
            term: 0,
            vote: 0,
            commit: 0,
            applied: 0,
            conf_state: bootstrap_conf.clone(),
            snapshot,
        };

        let mut report = RecoveryReport {
            torn_tail_bytes,
            snapshot_present: inner.snapshot.is_some(),
            snapshot_index: inner
                .snapshot
                .as_ref()
                .map(|s| s.get_metadata().index)
                .unwrap_or(0),
            ..Default::default()
        };

        if let Some(state) = durable_state {
            inner.term = state.term;
            inner.vote = state.vote;
            inner.commit = state.commit;
            inner.applied = state.applied;
            inner.conf_state = state.conf_state;
        }

        // §3.3/§3.6: clamp and let the snapshot's index dominate the state file.
        let last_index = inner.last_index();
        if inner.commit > last_index {
            inner.commit = last_index;
            report.commit_clamped = true;
        }
        if let Some(snap) = inner.snapshot.as_ref() {
            let si = snap.get_metadata().index;
            if si > inner.commit {
                inner.commit = si;
                inner.applied = si;
                report.commit_clamped = true;
                report.applied_clamped = true;
            }
        }
        if inner.applied > inner.commit {
            inner.applied = inner.commit;
            report.applied_clamped = true;
        }

        report.first_index = inner.first_index();
        report.last_index = inner.last_index();
        report.commit = inner.commit;
        report.applied = inner.applied;
        report.entries_recovered = inner.meta.len() as u64;

        Ok((
            RaftStore {
                inner: Arc::new(Mutex::new(inner)),
            },
            report,
        ))
    }

    /// The directory backing this store.
    pub fn dir(&self) -> PathBuf {
        self.lock().dir.clone()
    }

    /// A snapshot of the store's recovered/current state (for tests and reports).
    pub fn hard_state(&self) -> HardState {
        let inner = self.lock();
        HardState {
            term: inner.term,
            vote: inner.vote,
            commit: inner.commit,
            ..Default::default()
        }
    }

    /// The durable applied watermark.
    pub fn applied(&self) -> u64 {
        self.lock().applied
    }

    /// The durable snapshot index (`0` if none).
    pub fn snapshot_index(&self) -> u64 {
        self.lock()
            .snapshot
            .as_ref()
            .map(|s| s.get_metadata().index)
            .unwrap_or(0)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("raft store mutex poisoned")
    }
}

// --- Storage trait ----------------------------------------------------------

impl Storage for RaftStore {
    fn initial_state(&self) -> raft::Result<RaftState> {
        let inner = self.lock();
        let hs = HardState {
            term: inner.term,
            vote: inner.vote,
            commit: inner.commit,
            ..Default::default()
        };
        Ok(RaftState::new(hs, inner.conf_state.clone()))
    }

    fn entries(
        &self,
        low: u64,
        high: u64,
        max_size: impl Into<Option<u64>>,
        _context: GetEntriesContext,
    ) -> raft::Result<Vec<Entry>> {
        let max_size = max_size.into();
        let mut inner = self.lock();
        let first = inner.first_index();
        if low < first {
            return Err(RaftError::Store(StorageError::Compacted));
        }
        let last = inner.last_index();
        if high > last + 1 {
            // The library never requests past `last_index + 1`; treat a violation
            // as a store error rather than panicking in a durable path.
            return Err(RaftError::Store(StorageError::Unavailable));
        }
        let mut ents = inner.read_entries(low, high).map_err(to_raft_err)?;
        raft::util::limit_size(&mut ents, max_size);
        Ok(ents)
    }

    fn term(&self, idx: u64) -> raft::Result<u64> {
        let inner = self.lock();
        inner.term_at(idx).map_err(to_raft_err)
    }

    fn first_index(&self) -> raft::Result<u64> {
        Ok(self.lock().first_index())
    }

    fn last_index(&self) -> raft::Result<u64> {
        Ok(self.lock().last_index())
    }

    fn snapshot(&self, request_index: u64, _to: u64) -> raft::Result<Snapshot> {
        let inner = self.lock();
        let mut snap = inner.current_snapshot();
        if snap.get_metadata().index < request_index {
            snap.mut_metadata().index = request_index;
        }
        Ok(snap)
    }
}

// --- Inner: log addressing --------------------------------------------------

impl Inner {
    fn first_index(&self) -> u64 {
        match self.meta.first() {
            Some(m) => m.index,
            None => self.snapshot_base_index() + 1,
        }
    }

    fn last_index(&self) -> u64 {
        match self.meta.last() {
            Some(m) => m.index,
            None => self.snapshot_base_index(),
        }
    }

    fn snapshot_base_index(&self) -> u64 {
        self.snapshot
            .as_ref()
            .map(|s| s.get_metadata().index)
            .unwrap_or(0)
    }

    fn term_at(&self, idx: u64) -> Result<u64> {
        // A store with no snapshot has its base at index 0 with term 0. The
        // library asks a fresh node for `term(0)` (`RaftLog::last_term`), so that
        // must answer 0 rather than `Compacted`.
        let snap_index = self.snapshot_base_index();
        if idx == snap_index {
            return Ok(self
                .snapshot
                .as_ref()
                .map(|s| s.get_metadata().term)
                .unwrap_or(0));
        }
        let first = self.first_index();
        if idx < first {
            return Err(Error::Consensus(RaftError::Store(StorageError::Compacted)));
        }
        if idx > self.last_index() {
            return Err(Error::Consensus(RaftError::Store(
                StorageError::Unavailable,
            )));
        }
        let base = self.meta[0].index;
        Ok(self.meta[(idx - base) as usize].term)
    }

    /// Read the entries in `[low, high)` from the log file.
    fn read_entries(&mut self, low: u64, high: u64) -> Result<Vec<Entry>> {
        if self.meta.is_empty() {
            return Ok(Vec::new());
        }
        let base = self.meta[0].index;
        let lo = (low - base) as usize;
        let hi = (high - base) as usize;
        let mut out = Vec::with_capacity(hi - lo);
        for meta in self.meta[lo..hi].iter() {
            let mut payload = vec![0u8; meta.len as usize];
            self.log_file
                .seek(SeekFrom::Start(meta.offset))
                .map_err(Error::StoreIo)?;
            self.log_file
                .read_exact(&mut payload)
                .map_err(Error::StoreIo)?;
            out.push(decode_entry(&payload)?);
        }
        Ok(out)
    }

    /// The snapshot to serve: the durable one if present, else a metadata-only
    /// snapshot built from the current commit index (matching `MemStorage`).
    fn current_snapshot(&self) -> Snapshot {
        if let Some(snap) = self.snapshot.as_ref() {
            return snap.clone();
        }
        self.snapshot_at_commit()
    }

    fn snapshot_at_commit(&self) -> Snapshot {
        let mut snap = Snapshot::default();
        let index = self.commit;
        let term = if index == 0 {
            0
        } else {
            self.term_at(index).unwrap_or(0)
        };
        let meta = snap.mut_metadata();
        meta.index = index;
        meta.term = term;
        meta.set_conf_state(self.conf_state.clone());
        snap
    }

    fn encode_state(&self) -> Result<Vec<u8>> {
        let conf = self
            .conf_state
            .write_to_bytes()
            .map_err(|e| Error::StoreCorrupt {
                file: "raft.state",
                reason: e.to_string(),
            })?;
        let mut body = Vec::new();
        body.extend_from_slice(STATE_MAGIC);
        body.extend_from_slice(&STATE_FORMAT_VERSION.to_le_bytes());
        body.extend_from_slice(&self.term.to_le_bytes());
        body.extend_from_slice(&self.vote.to_le_bytes());
        body.extend_from_slice(&self.commit.to_le_bytes());
        body.extend_from_slice(&self.applied.to_le_bytes());
        body.extend_from_slice(&(conf.len() as u32).to_le_bytes());
        body.extend_from_slice(&conf);
        let crc = crc32fast::hash(&body);
        body.extend_from_slice(&crc.to_le_bytes());
        Ok(body)
    }

    /// Rewrite `raft.state` atomically to reflect the current in-memory values.
    fn flush_state(&self) -> Result<()> {
        let bytes = self.encode_state()?;
        atomic_write(&self.dir.join("raft.state"), &bytes)
    }

    fn write_snapshot_file(&self, snapshot: &Snapshot) -> Result<()> {
        let meta = snapshot
            .get_metadata()
            .write_to_bytes()
            .map_err(|e| Error::StoreCorrupt {
                file: "raft.snapshot",
                reason: e.to_string(),
            })?;
        let data = snapshot.data.as_ref();
        let mut body = Vec::new();
        body.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        body.extend_from_slice(&meta);
        body.extend_from_slice(&(data.len() as u64).to_le_bytes());
        body.extend_from_slice(data);
        let crc = crc32fast::hash(&body);
        let mut out = Vec::with_capacity(body.len() + 4);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&body);
        atomic_write(&self.dir.join("raft.snapshot"), &out)
    }
}

// --- Mutation surface used by the consensus driver --------------------------

/// The mutation surface a driver needs beyond the read-only [`Storage`] trait.
///
/// Implemented by `MemStorage` (the in-memory feasibility path) and by
/// [`RaftStore`] (the durable path). Every method is fallible on the durable
/// path and **must** be `?`-propagated: a persistence failure must abort the
/// `Ready` instead of advancing past it (`phase-2-raft-persistence.md` §4).
pub trait MutableStorage: Storage + Clone + 'static {
    /// Construct a store for a **new** member `id` of partition `vp`.
    ///
    /// `root` is the durable root when the backend is on disk, or `None` for the
    /// in-memory backend. `initial` seeds a fresh store's membership; an empty
    /// `ConfState` leaves it uninitialized (the node catches up by snapshot).
    fn new_member(root: Option<&Path>, vp: VpId, id: u64, initial: &ConfState) -> Result<Self>;

    /// Append entries, truncating any conflicting suffix. Durability boundary on
    /// the durable path.
    fn append_entries(&self, entries: &[Entry]) -> Result<()>;

    /// Persist the hard state (`term`/`vote`/`commit`) from a `Ready`.
    fn save_hard_state(&self, hs: &HardState) -> Result<()>;

    /// Persist the commit index (an optimization; never an authority — §3.4).
    fn save_commit(&self, commit: u64) -> Result<()>;

    /// Persist the applied watermark.
    fn save_applied(&self, applied: u64) -> Result<()>;

    /// Persist the group membership.
    fn save_conf_state(&self, cs: &ConfState) -> Result<()>;

    /// Install a leader-shipped snapshot (fixed ordering — §3.6).
    fn apply_snapshot(&self, snapshot: Snapshot) -> Result<()>;

    /// Compact the log up to `index`, persisting a snapshot at `index` whose
    /// payload is `payload`. Retained entries are those **after** `index`.
    fn compact_log(&self, index: u64, payload: Vec<u8>) -> Result<()>;
}

impl MutableStorage for MemStorage {
    fn new_member(_root: Option<&Path>, _vp: VpId, _id: u64, initial: &ConfState) -> Result<Self> {
        if *initial == ConfState::default() {
            Ok(MemStorage::new())
        } else {
            Ok(MemStorage::new_with_conf_state((
                initial.voters.clone(),
                initial.learners.clone(),
            )))
        }
    }

    fn append_entries(&self, entries: &[Entry]) -> Result<()> {
        self.wl().append(entries).map_err(Error::Consensus)
    }

    fn save_hard_state(&self, hs: &HardState) -> Result<()> {
        self.wl().set_hardstate(hs.clone());
        Ok(())
    }

    fn save_commit(&self, commit: u64) -> Result<()> {
        self.wl().mut_hard_state().set_commit(commit);
        Ok(())
    }

    fn save_applied(&self, _applied: u64) -> Result<()> {
        // `MemStorage` keeps the applied pointer in the library; nothing to do.
        Ok(())
    }

    fn save_conf_state(&self, cs: &ConfState) -> Result<()> {
        self.wl().set_conf_state(cs.clone());
        Ok(())
    }

    fn apply_snapshot(&self, snapshot: Snapshot) -> Result<()> {
        self.wl().apply_snapshot(snapshot).map_err(Error::Consensus)
    }

    fn compact_log(&self, index: u64, _payload: Vec<u8>) -> Result<()> {
        // `MemStorage` snapshots carry no payload, so the payload is dropped.
        self.wl().compact(index).map_err(Error::Consensus)
    }
}

impl MutableStorage for RaftStore {
    fn new_member(root: Option<&Path>, vp: VpId, id: u64, initial: &ConfState) -> Result<Self> {
        let root = root.ok_or(Error::StoreCorrupt {
            file: "raft.log",
            reason: "a durable store requires a root directory".into(),
        })?;
        let dir = replica_dir(root, vp, id);
        let (store, _report) = RaftStore::open(dir, initial)?;
        Ok(store)
    }

    fn append_entries(&self, entries: &[Entry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.lock().append_locked(entries)
    }

    fn save_hard_state(&self, hs: &HardState) -> Result<()> {
        let mut inner = self.lock();
        inner.term = hs.term;
        inner.vote = hs.vote;
        inner.commit = hs.commit;
        inner.flush_state()?;
        // The vote and any advanced commit index are now on stable storage.
        fault::fire(FaultPoint::AfterHardStatePersist);
        Ok(())
    }

    fn save_commit(&self, commit: u64) -> Result<()> {
        let mut inner = self.lock();
        if inner.commit == commit {
            return Ok(());
        }
        inner.commit = commit;
        inner.flush_state()
    }

    fn save_applied(&self, applied: u64) -> Result<()> {
        let mut inner = self.lock();
        if inner.applied == applied {
            return Ok(());
        }
        inner.applied = applied;
        inner.flush_state()
    }

    fn save_conf_state(&self, cs: &ConfState) -> Result<()> {
        let mut inner = self.lock();
        inner.conf_state = cs.clone();
        inner.flush_state()
    }

    fn apply_snapshot(&self, snapshot: Snapshot) -> Result<()> {
        self.lock().apply_snapshot_locked(snapshot)
    }

    fn compact_log(&self, index: u64, payload: Vec<u8>) -> Result<()> {
        self.lock().compact_locked(index, payload)
    }
}

impl Inner {
    /// Append to the durable log, truncating a conflicting suffix first.
    fn append_locked(&mut self, entries: &[Entry]) -> Result<()> {
        fault::fire(FaultPoint::BeforeLogAppend);
        let first_new = entries[0].get_index();
        let first = self.first_index();
        if first_new < first {
            return Err(Error::AppendCompacted {
                index: first_new,
                first_index: first,
            });
        }
        let last = self.last_index();
        if first_new > last + 1 {
            return Err(Error::AppendGap {
                index: first_new,
                last_index: last,
            });
        }

        // Conflict truncation: drop any retained entry at/after `first_new`.
        if let Some(pos) = self.meta.iter().position(|m| m.index == first_new) {
            let cut = self.meta[pos].offset;
            self.log_file.set_len(cut).map_err(Error::StoreIo)?;
            self.log_len = cut;
            self.meta.truncate(pos);
        }

        let mut offset = self.log_len;
        let mut buf = Vec::new();
        let mut new_meta = Vec::with_capacity(entries.len());
        for e in entries {
            let payload = encode_entry(e);
            let frame = encode_frame(&payload);
            let entry_offset = offset + FRAME_HEADER_LEN as u64;
            new_meta.push(EntryMeta {
                index: e.get_index(),
                term: e.term,
                offset: entry_offset,
                len: payload.len() as u32,
            });
            buf.extend_from_slice(&frame);
            offset += frame.len() as u64;
        }
        self.log_file
            .seek(SeekFrom::Start(self.log_len))
            .map_err(Error::StoreIo)?;
        self.log_file.write_all(&buf).map_err(Error::StoreIo)?;
        // Bytes are in the file but not yet `fsync`ed; the in-memory bookkeeping
        // (log_len/meta) is not updated yet either.
        fault::fire(FaultPoint::DuringLogAppend);
        self.log_file.sync_all().map_err(Error::StoreIo)?;
        fault::fire(FaultPoint::AfterLogAppend);
        self.log_len = offset;
        self.meta.extend(new_meta);
        Ok(())
    }

    /// Install a snapshot with the fixed §3.6 ordering: snapshot → log reset →
    /// state.
    fn apply_snapshot_locked(&mut self, snapshot: Snapshot) -> Result<()> {
        let index = snapshot.get_metadata().index;
        if self.first_index() > index {
            return Err(Error::Consensus(RaftError::Store(
                StorageError::SnapshotOutOfDate,
            )));
        }
        // 1. Persist the snapshot durably.
        fault::fire(FaultPoint::BeforeSnapshotPersist);
        self.write_snapshot_file(&snapshot)?;
        // 2. Reset the log: its prefix is now inside the snapshot.
        self.log_file
            .set_len(LOG_HEADER_LEN as u64)
            .map_err(Error::StoreIo)?;
        self.log_file
            .seek(SeekFrom::Start(LOG_HEADER_LEN as u64))
            .map_err(Error::StoreIo)?;
        self.log_len = LOG_HEADER_LEN as u64;
        self.meta.clear();
        // 3. Persist state.
        self.term = self.term.max(snapshot.get_metadata().term);
        self.commit = index;
        self.applied = index;
        self.conf_state = snapshot.get_metadata().get_conf_state().clone();
        self.snapshot = Some(snapshot);
        self.flush_state()
    }

    /// Compact the log up to `index`, persisting a snapshot at `index`.
    fn compact_locked(&mut self, index: u64, payload: Vec<u8>) -> Result<()> {
        if index <= self.first_index() {
            return Ok(());
        }
        if index > self.last_index() + 1 {
            return Err(Error::CompactBeyondLog {
                index,
                last_index: self.last_index(),
            });
        }
        let term = self.term_at(index)?;

        // Persist a snapshot at the compact point carrying the captured payload.
        let mut snap = Snapshot::default();
        {
            let meta = snap.mut_metadata();
            meta.index = index;
            meta.term = term;
            meta.set_conf_state(self.conf_state.clone());
        }
        snap.data = payload.into();
        fault::fire(FaultPoint::BeforeSnapshotPersist);
        self.write_snapshot_file(&snap)?;
        fault::fire(FaultPoint::AfterSnapshotPersist);
        self.snapshot = Some(snap);

        // Retain only the entries after `index`; rewrite the log atomically.
        let keep_from = self
            .meta
            .iter()
            .position(|m| m.index > index)
            .unwrap_or(self.meta.len());
        let retained: Vec<EntryMeta> = self.meta[keep_from..].to_vec();
        let mut payloads: Vec<Vec<u8>> = Vec::with_capacity(retained.len());
        for meta in &retained {
            let mut buf = vec![0u8; meta.len as usize];
            self.log_file
                .seek(SeekFrom::Start(meta.offset))
                .map_err(Error::StoreIo)?;
            self.log_file.read_exact(&mut buf).map_err(Error::StoreIo)?;
            payloads.push(buf);
        }
        self.rewrite_log(&payloads)?;

        // commit/applied stay; they were already ≥ index.
        self.flush_state()
    }

    /// Atomically rewrite `raft.log` as a fresh header plus `payloads`, and
    /// re-open it. Crash-safe: the replacement is a `fsync`ed temp file renamed
    /// over the original.
    fn rewrite_log(&mut self, payloads: &[Vec<u8>]) -> Result<()> {
        let tmp = with_suffix(&self.log_path, ".rewrite");
        let mut buf = Vec::new();
        buf.extend_from_slice(&encode_log_header());
        let mut meta = Vec::with_capacity(payloads.len());
        let mut offset = LOG_HEADER_LEN as u64;
        for payload in payloads {
            let frame = encode_frame(payload);
            let entry_offset = offset + FRAME_HEADER_LEN as u64;
            // The index/term for the meta are decoded back from the payload (the
            // payload is self-describing).
            let (index, term, _, _, _) = decode_entry_parts(payload)?;
            meta.push(EntryMeta {
                index,
                term,
                offset: entry_offset,
                len: payload.len() as u32,
            });
            buf.extend_from_slice(&frame);
            offset += frame.len() as u64;
        }
        {
            let mut file = File::create(&tmp).map_err(Error::StoreIo)?;
            file.write_all(&buf).map_err(Error::StoreIo)?;
            file.sync_all().map_err(Error::StoreIo)?;
        }
        std::fs::rename(&tmp, &self.log_path).map_err(Error::StoreIo)?;
        sync_dir(&self.log_path)?;
        self.log_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.log_path)
            .map_err(Error::StoreIo)?;
        self.log_file
            .seek(SeekFrom::End(0))
            .map_err(Error::StoreIo)?;
        self.log_len = offset;
        self.meta = meta;
        Ok(())
    }
}

// --- framing ----------------------------------------------------------------

fn encode_log_header() -> [u8; LOG_HEADER_LEN] {
    let mut header = [0u8; LOG_HEADER_LEN];
    header[..8].copy_from_slice(LOG_MAGIC);
    header[8..12].copy_from_slice(&LOG_FORMAT_VERSION.to_le_bytes());
    header
}

fn entry_type_code(t: EntryType) -> u8 {
    match t {
        EntryType::EntryConfChange => 1,
        EntryType::EntryConfChangeV2 => 2,
        _ => 0,
    }
}

fn entry_type_from(code: u8) -> EntryType {
    match code {
        1 => EntryType::EntryConfChange,
        2 => EntryType::EntryConfChangeV2,
        _ => EntryType::EntryNormal,
    }
}

fn encode_entry(e: &Entry) -> Vec<u8> {
    let mut p = Vec::new();
    write_uvarint(&mut p, e.get_index());
    write_uvarint(&mut p, e.term);
    p.push(entry_type_code(e.get_entry_type()));
    write_uvarint(&mut p, e.data.len() as u64);
    p.extend_from_slice(e.data.as_ref());
    write_uvarint(&mut p, e.context.len() as u64);
    p.extend_from_slice(e.context.as_ref());
    p
}

fn codec_err(e: redunt_core::Error) -> Error {
    Error::LogCorrupt {
        offset: 0,
        reason: e.to_string(),
    }
}

/// The decoded fields of one entry payload.
type EntryParts = (u64, u64, u8, Vec<u8>, Vec<u8>);

fn decode_entry_parts(payload: &[u8]) -> Result<EntryParts> {
    let mut pos = 0usize;
    let index = read_uvarint(payload, &mut pos).map_err(codec_err)?;
    let term = read_uvarint(payload, &mut pos).map_err(codec_err)?;
    let ty = read_bytes(payload, &mut pos, 1).map_err(codec_err)?[0];
    let dlen = read_uvarint(payload, &mut pos).map_err(codec_err)? as usize;
    let data = read_bytes(payload, &mut pos, dlen)
        .map_err(codec_err)?
        .to_vec();
    let clen = read_uvarint(payload, &mut pos).map_err(codec_err)? as usize;
    let context = read_bytes(payload, &mut pos, clen)
        .map_err(codec_err)?
        .to_vec();
    Ok((index, term, ty, data, context))
}

fn decode_entry(payload: &[u8]) -> Result<Entry> {
    let (index, term, ty, data, context) = decode_entry_parts(payload)?;
    let mut e = Entry::default();
    e.set_index(index);
    e.term = term;
    e.set_entry_type(entry_type_from(ty));
    e.data = data.into();
    e.context = context.into();
    Ok(e)
}

fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

// --- file open / recovery ---------------------------------------------------

/// Open (creating if absent) `raft.log`, recover it, and return the file, its
/// length, the retained-entry metadata, and the number of torn-tail bytes
/// discarded.
#[allow(clippy::type_complexity)]
fn open_log(path: &Path) -> Result<(File, u64, Vec<EntryMeta>, u64)> {
    let existed = path.exists();
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(Error::StoreIo)?;
    if !existed {
        sync_dir(path)?;
    }

    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(Error::StoreIo)?;

    if bytes.len() < LOG_HEADER_LEN {
        // Empty or header-less fragment: (re)write a clean header. Whatever was
        // there was never a valid frame.
        let torn = bytes.len() as u64;
        file.set_len(0).map_err(Error::StoreIo)?;
        file.seek(SeekFrom::Start(0)).map_err(Error::StoreIo)?;
        file.write_all(&encode_log_header())
            .map_err(Error::StoreIo)?;
        file.sync_all().map_err(Error::StoreIo)?;
        file.seek(SeekFrom::End(0)).map_err(Error::StoreIo)?;
        return Ok((file, LOG_HEADER_LEN as u64, Vec::new(), torn));
    }
    if &bytes[..8] != LOG_MAGIC {
        return Err(Error::StoreFormat {
            file: "raft.log",
            version: 0,
        });
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != LOG_FORMAT_VERSION {
        return Err(Error::StoreFormat {
            file: "raft.log",
            version: version as u64,
        });
    }

    let mut meta: Vec<EntryMeta> = Vec::new();
    let mut pos = LOG_HEADER_LEN;
    let mut last_valid_end = LOG_HEADER_LEN;
    while pos < bytes.len() {
        let remaining = bytes.len() - pos;
        if remaining < FRAME_HEADER_LEN {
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
            break;
        }
        if remaining - FRAME_HEADER_LEN < len {
            break;
        }
        let payload_start = pos + FRAME_HEADER_LEN;
        let payload_end = payload_start + len;
        let payload = &bytes[payload_start..payload_end];
        if crc32fast::hash(payload) != crc || decode_entry_parts(payload).is_err() {
            if has_valid_frame_after(&bytes, payload_start + 1) {
                return Err(Error::LogCorrupt {
                    offset: pos as u64,
                    reason: "checksum mismatch with a valid frame following".into(),
                });
            }
            break;
        }
        let (index, term, _, _, _) = decode_entry_parts(payload)?;
        meta.push(EntryMeta {
            index,
            term,
            offset: payload_start as u64,
            len: len as u32,
        });
        pos = payload_end;
        last_valid_end = pos;
    }

    if last_valid_end != bytes.len() {
        file.set_len(last_valid_end as u64)
            .map_err(Error::StoreIo)?;
        file.sync_all().map_err(Error::StoreIo)?;
    }
    file.seek(SeekFrom::End(0)).map_err(Error::StoreIo)?;
    let torn = bytes.len() as u64 - last_valid_end as u64;
    Ok((file, last_valid_end as u64, meta, torn))
}

/// Bounded forward scan used to distinguish a torn tail from a mid-log hole —
/// the same rule the database WAL applies (`wal.rs`), reached independently.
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
        let payload = &bytes[payload_start..payload_end];
        if crc32fast::hash(payload) == crc && decode_entry_parts(payload).is_ok() {
            return true;
        }
    }
    false
}

struct StateFields {
    term: u64,
    vote: u64,
    commit: u64,
    applied: u64,
    conf_state: ConfState,
}

/// Load `raft.state` if it exists. A missing file returns `None` (a fresh
/// store); a present-but-corrupt file is a **hard error**, never a guess.
fn load_state(path: &Path) -> Result<Option<StateFields>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::StoreIo(e)),
    };
    if bytes.len() < 8 + 4 + 32 + 4 + 4 {
        return Err(Error::StoreCorrupt {
            file: "raft.state",
            reason: "shorter than the fixed header".into(),
        });
    }
    if &bytes[..8] != STATE_MAGIC {
        return Err(Error::StoreFormat {
            file: "raft.state",
            version: 0,
        });
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != STATE_FORMAT_VERSION {
        return Err(Error::StoreFormat {
            file: "raft.state",
            version: version as u64,
        });
    }
    let crc_pos = bytes.len() - 4;
    let stored_crc = u32::from_le_bytes([
        bytes[crc_pos],
        bytes[crc_pos + 1],
        bytes[crc_pos + 2],
        bytes[crc_pos + 3],
    ]);
    if crc32fast::hash(&bytes[..crc_pos]) != stored_crc {
        return Err(Error::StoreCorrupt {
            file: "raft.state",
            reason: "crc mismatch".into(),
        });
    }
    let mut p = 12usize;
    let term = read_u64(&bytes, &mut p);
    let vote = read_u64(&bytes, &mut p);
    let commit = read_u64(&bytes, &mut p);
    let applied = read_u64(&bytes, &mut p);
    let conf_len =
        u32::from_le_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]) as usize;
    p += 4;
    let conf_end = p + conf_len;
    if conf_end > crc_pos {
        return Err(Error::StoreCorrupt {
            file: "raft.state",
            reason: "conf state runs past the body".into(),
        });
    }
    let mut conf_state = ConfState::default();
    conf_state
        .merge_from_bytes(&bytes[p..conf_end])
        .map_err(|e| Error::StoreCorrupt {
            file: "raft.state",
            reason: e.to_string(),
        })?;
    Ok(Some(StateFields {
        term,
        vote,
        commit,
        applied,
        conf_state,
    }))
}

fn load_snapshot(path: &Path) -> Result<Option<Snapshot>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::StoreIo(e)),
    };
    if bytes.len() < 8 {
        return Err(Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: "shorter than the fixed header".into(),
        });
    }
    let stored_crc = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if crc32fast::hash(&bytes[4..]) != stored_crc {
        return Err(Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: "crc mismatch".into(),
        });
    }
    let meta_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let meta_start = 8;
    let meta_end = meta_start + meta_len;
    if meta_end + 8 > bytes.len() {
        return Err(Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: "metadata or payload header runs past the file".into(),
        });
    }
    let mut metadata = SnapshotMetadata::default();
    metadata
        .merge_from_bytes(&bytes[meta_start..meta_end])
        .map_err(|e| Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: e.to_string(),
        })?;
    let mut q = meta_end;
    let data_len = read_u64(&bytes, &mut q);
    let data_end = q + data_len as usize;
    if data_end != bytes.len() {
        return Err(Error::StoreCorrupt {
            file: "raft.snapshot",
            reason: "payload length does not match the file".into(),
        });
    }
    let snapshot = Snapshot {
        metadata: protobuf::SingularPtrField::some(metadata),
        data: bytes[q..data_end].to_vec().into(),
        ..Default::default()
    };
    Ok(Some(snapshot))
}

fn read_u64(bytes: &[u8], pos: &mut usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&bytes[*pos..*pos + 8]);
    *pos += 8;
    u64::from_le_bytes(v)
}

// --- small helpers ----------------------------------------------------------

/// The directory a replica's store lives in: `<root>/<vp>/node-<id>/` (§3.2).
pub fn replica_dir(root: &Path, vp: VpId, id: u64) -> PathBuf {
    root.join(vp.get().to_string()).join(format!("node-{id}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Write `bytes` to `path` atomically: `write …tmp` → `fsync` → `rename` →
/// `fsync(dir)`.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = with_suffix(path, ".tmp");
    {
        let mut file = File::create(&tmp).map_err(Error::StoreIo)?;
        file.write_all(bytes).map_err(Error::StoreIo)?;
        file.sync_all().map_err(Error::StoreIo)?;
    }
    std::fs::rename(&tmp, path).map_err(Error::StoreIo)?;
    sync_dir(path)
}

/// `fsync` a path's parent directory so a created/renamed file entry is durable.
/// Best-effort: platforms without directory handles simply skip it.
fn sync_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                dir.sync_all().map_err(Error::StoreIo)?;
            }
        }
    }
    Ok(())
}

fn to_raft_err(e: Error) -> RaftError {
    match e {
        Error::Consensus(r) => r,
        other => RaftError::Store(StorageError::Other(Box::new(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conf(voters: &[u64]) -> ConfState {
        ConfState {
            voters: voters.to_vec(),
            ..Default::default()
        }
    }

    fn entry(index: u64, term: u64, data: &[u8]) -> Entry {
        let mut e = Entry::default();
        e.set_index(index);
        e.term = term;
        e.data = data.to_vec().into();
        e
    }

    fn open(dir: &Path) -> (RaftStore, RecoveryReport) {
        RaftStore::open(dir, &conf(&[1, 2, 3])).unwrap()
    }

    #[test]
    fn a_fresh_store_is_uninitialized_when_no_conf_given() {
        let dir = tempfile::tempdir().unwrap();
        let (store, report) = RaftStore::open(dir.path(), &ConfState::default()).unwrap();
        assert!(!store.initial_state().unwrap().initialized());
        assert_eq!(report.last_index, 0);
        assert_eq!(store.first_index().unwrap(), 1);
    }

    #[test]
    fn append_then_reopen_recovers_the_log_and_state() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (store, _) = open(dir.path());
            store
                .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b")])
                .unwrap();
            let hs = HardState {
                term: 1,
                vote: 1,
                commit: 2,
                ..Default::default()
            };
            store.save_hard_state(&hs).unwrap();
            store.save_applied(2).unwrap();
        }
        let (store, report) = open(dir.path());
        assert_eq!(report.first_index, 1);
        assert_eq!(report.last_index, 2);
        assert_eq!(report.commit, 2);
        assert_eq!(report.applied, 2);
        assert_eq!(report.entries_recovered, 2);
        let ents = store
            .entries(1, 3, None, GetEntriesContext::empty(false))
            .unwrap();
        assert_eq!(ents.len(), 2);
        assert_eq!(ents[0].data.as_ref(), b"a");
        assert_eq!(ents[1].data.as_ref(), b"b");
        let st = store.initial_state().unwrap();
        assert_eq!(st.hard_state.term, 1);
        assert_eq!(st.hard_state.vote, 1);
        assert_eq!(st.hard_state.commit, 2);
        assert!(st.initialized());
    }

    #[test]
    fn a_conflict_truncates_the_suffix_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = open(dir.path());
        store
            .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"x"), entry(3, 1, b"y")])
            .unwrap();
        // A new leader overwrites from index 2.
        store
            .append_entries(&[entry(2, 2, b"p"), entry(3, 2, b"q")])
            .unwrap();
        let ents = store
            .entries(1, 4, None, GetEntriesContext::empty(false))
            .unwrap();
        assert_eq!(ents.len(), 3);
        assert_eq!(ents[0].data.as_ref(), b"a");
        assert_eq!(ents[1].data.as_ref(), b"p");
        assert_eq!(ents[2].data.as_ref(), b"q");
        assert_eq!(ents[1].term, 2);
    }

    #[test]
    fn append_below_the_compacted_boundary_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = open(dir.path());
        store
            .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b"), entry(3, 1, b"c")])
            .unwrap();
        store.compact_log(2, b"snap".to_vec()).unwrap();
        assert!(matches!(
            store.append_entries(&[entry(1, 1, b"z")]),
            Err(Error::AppendCompacted { .. })
        ));
    }

    #[test]
    fn a_torn_tail_is_truncated_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (store, _) = open(dir.path());
            store
                .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b")])
                .unwrap();
        }
        // Simulate a crash that left a partial third frame.
        let log = dir.path().join("raft.log");
        let mut bytes = std::fs::read(&log).unwrap();
        let frame = encode_frame(&encode_entry(&entry(3, 1, b"c")));
        bytes.extend_from_slice(&frame[..frame.len() - 3]);
        std::fs::write(&log, &bytes).unwrap();

        let (store, report) = open(dir.path());
        assert!(report.torn_tail_bytes > 0);
        assert_eq!(report.last_index, 2);
        store.append_entries(&[entry(3, 1, b"d")]).unwrap();
        let ents = store
            .entries(1, 4, None, GetEntriesContext::empty(false))
            .unwrap();
        assert_eq!(ents[2].data.as_ref(), b"d");
    }

    #[test]
    fn a_mid_log_hole_is_a_hard_error() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (store, _) = open(dir.path());
            store
                .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b"), entry(3, 1, b"c")])
                .unwrap();
        }
        let log = dir.path().join("raft.log");
        let mut bytes = std::fs::read(&log).unwrap();
        // Corrupt the *payload* of the second frame (leaving its declared length
        // valid) so the third frame is still a valid frame after it: a genuine
        // mid-log hole, not a torn tail.
        let second_payload = LOG_HEADER_LEN
            + (FRAME_HEADER_LEN + encode_entry(&entry(1, 1, b"a")).len())
            + FRAME_HEADER_LEN;
        bytes[second_payload] ^= 0xff;
        std::fs::write(&log, &bytes).unwrap();
        assert!(matches!(
            RaftStore::open(dir.path(), &conf(&[1, 2, 3])),
            Err(Error::LogCorrupt { .. })
        ));
    }

    #[test]
    fn a_corrupt_state_file_is_a_hard_error() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (store, _) = open(dir.path());
            store.save_conf_state(&conf(&[1, 2, 3])).unwrap();
        }
        let state = dir.path().join("raft.state");
        let mut bytes = std::fs::read(&state).unwrap();
        let n = bytes.len();
        bytes[n - 1] ^= 0xff;
        std::fs::write(&state, &bytes).unwrap();
        assert!(matches!(
            RaftStore::open(dir.path(), &conf(&[1, 2, 3])),
            Err(Error::StoreCorrupt {
                file: "raft.state",
                ..
            })
        ));
    }

    #[test]
    fn recovery_clamps_commit_and_applied_to_the_durable_log() {
        let dir = tempfile::tempdir().unwrap();
        {
            let (store, _) = open(dir.path());
            store.append_entries(&[entry(1, 1, b"a")]).unwrap();
            // Persist a commit/applied that points past the durable log (as if a
            // state file was written before the log).
            let hs = HardState {
                term: 1,
                commit: 9,
                ..Default::default()
            };
            store.save_hard_state(&hs).unwrap();
            store.save_applied(9).unwrap();
        }
        let (_store, report) = open(dir.path());
        assert_eq!(report.last_index, 1);
        assert_eq!(report.commit, 1);
        assert_eq!(report.applied, 1);
        assert!(report.commit_clamped);
        assert!(report.applied_clamped);
        assert!(report.was_clamped());
    }

    #[test]
    fn compaction_persists_a_snapshot_and_drops_the_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = open(dir.path());
        store
            .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b"), entry(3, 1, b"c")])
            .unwrap();
        store.compact_log(2, b"payload".to_vec()).unwrap();
        assert_eq!(store.first_index().unwrap(), 3);
        assert_eq!(store.snapshot_index(), 2);
        // The snapshot carries the payload.
        let snap = store.snapshot(0, 0).unwrap();
        assert_eq!(snap.get_metadata().index, 2);
        assert_eq!(snap.data.as_ref(), b"payload");
        // Reopen: the snapshot survives and dominates.
        drop(store);
        let (store, report) = open(dir.path());
        assert_eq!(report.snapshot_index, 2);
        assert!(report.snapshot_present);
        assert_eq!(store.first_index().unwrap(), 3);
    }

    #[test]
    fn installing_a_snapshot_resets_the_log_and_dominates_state() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = open(dir.path());
        store
            .append_entries(&[entry(1, 1, b"a"), entry(2, 1, b"b")])
            .unwrap();
        let mut snap = Snapshot::default();
        snap.mut_metadata().index = 5;
        snap.mut_metadata().term = 3;
        snap.mut_metadata().set_conf_state(conf(&[1, 2, 3]));
        snap.data = b"state".to_vec().into();
        store.apply_snapshot(snap).unwrap();
        assert_eq!(store.first_index().unwrap(), 6);
        assert_eq!(store.last_index().unwrap(), 5);
        assert_eq!(store.hard_state().commit, 5);
        assert_eq!(store.applied(), 5);
        assert_eq!(store.hard_state().term, 3);
    }
}
