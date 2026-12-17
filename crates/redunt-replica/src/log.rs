//! The replicated log: the per-partition **Raft log**, which for a replicated
//! partition *is* the replicated write-ahead log (replication.md §3).
//!
//! The log is a sequence of term-stamped entries addressed by a **1-based,
//! monotonic index**. A prefix may be **compacted** once it is committed and
//! applied; the compacted prefix is represented by a **snapshot boundary**
//! `(snapshot_index, snapshot_term)` so the log stays replayable (replication.md
//! §5). This module models the log's *data structure and invariants*; the
//! consensus algorithm that decides what is committed is delegated to the
//! harness ([`crate::group`]) and, in a real system, to an established Raft
//! library — never reimplemented here.

use crate::error::{Error, Result};

/// One replicated log entry: a term-stamped, opaque command.
///
/// `command` is the replicated write payload (an MVCC/WAL command). The harness
/// treats it as opaque bytes; the log never interprets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// The entry's 1-based, monotonically increasing position in the log.
    pub index: u64,
    /// The leader term during which the entry was appended.
    pub term: u64,
    /// The opaque replicated command.
    pub command: Vec<u8>,
}

/// A single replica's copy of a partition's log, with a compacted prefix.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ReplicatedLog {
    /// Index of the last entry folded into the retained snapshot (`0` = none).
    snapshot_index: u64,
    /// Term of the entry at `snapshot_index`.
    snapshot_term: u64,
    /// Retained entries, contiguous and ordered by ascending index.
    entries: Vec<LogEntry>,
}

impl ReplicatedLog {
    /// An empty log with no snapshot boundary.
    pub fn new() -> Self {
        Self::default()
    }

    /// The last (highest) retained index, or the snapshot index when the log is
    /// fully compacted. `0` for a brand-new log.
    pub fn last_index(&self) -> u64 {
        self.entries
            .last()
            .map(|e| e.index)
            .unwrap_or(self.snapshot_index)
    }

    /// The term of the entry at [`Self::last_index`] (the snapshot term when the
    /// log is empty).
    pub fn last_term(&self) -> u64 {
        self.entries
            .last()
            .map(|e| e.term)
            .unwrap_or(self.snapshot_term)
    }

    /// The first retained (non-compacted) index; `snapshot_index + 1`.
    pub fn first_index(&self) -> u64 {
        self.snapshot_index + 1
    }

    /// The index folded into the retained snapshot (`0` = none).
    pub fn snapshot_index(&self) -> u64 {
        self.snapshot_index
    }

    /// The term folded into the retained snapshot.
    pub fn snapshot_term(&self) -> u64 {
        self.snapshot_term
    }

    /// The number of retained (non-compacted) entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the log holds no retained entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `index` is retained (within `[first_index, last_index]`).
    pub fn contains(&self, index: u64) -> bool {
        index >= self.first_index() && index <= self.last_index()
    }

    /// Append a command at `term`, returning its new index.
    pub fn append(&mut self, term: u64, command: impl Into<Vec<u8>>) -> u64 {
        let index = self.last_index() + 1;
        self.entries.push(LogEntry {
            index,
            term,
            command: command.into(),
        });
        index
    }

    /// The term at `index`, if known.
    ///
    /// Returns the snapshot term when `index == snapshot_index`, the entry's term
    /// when retained, and `None` otherwise (including indices compacted away).
    pub fn term_at(&self, index: u64) -> Option<u64> {
        if index == self.snapshot_index {
            return Some(self.snapshot_term);
        }
        self.entry(index).ok().map(|e| e.term)
    }

    /// The entry at `index`, or a typed error when it is not retained.
    pub fn entry(&self, index: u64) -> Result<&LogEntry> {
        if !self.contains(index) {
            return Err(Error::IndexOutOfRange {
                index,
                first: self.first_index(),
                last: self.last_index(),
            });
        }
        Ok(&self.entries[(index - self.first_index()) as usize])
    }

    /// Drop the retained entries with `index <= upto`, folding them into the
    /// snapshot boundary (replication.md §5, log compaction).
    ///
    /// Compaction is a no-op when `upto <= snapshot_index` and rejected when
    /// `upto > last_index` (there is nothing to compact).
    pub fn compact(&mut self, upto: u64) -> Result<()> {
        if upto <= self.snapshot_index {
            return Ok(());
        }
        if upto > self.last_index() {
            return Err(Error::IndexOutOfRange {
                index: upto,
                first: self.first_index(),
                last: self.last_index(),
            });
        }
        let term = self.term_at(upto).ok_or(Error::IndexOutOfRange {
            index: upto,
            first: self.first_index(),
            last: self.last_index(),
        })?;
        self.entries.retain(|e| e.index > upto);
        self.snapshot_index = upto;
        self.snapshot_term = term;
        Ok(())
    }

    /// Truncate the log from `index` onward (Raft discards a divergent suffix
    /// before the leader overwrites it), keeping the retained prefix.
    ///
    /// Truncating at or below the snapshot boundary is rejected: the compacted
    /// prefix is immutable.
    pub fn truncate_from(&mut self, index: u64) -> Result<()> {
        if index <= self.snapshot_index {
            return Err(Error::IndexOutOfRange {
                index,
                first: self.first_index(),
                last: self.last_index(),
            });
        }
        self.entries.retain(|e| e.index < index);
        Ok(())
    }

    /// The retained entries in `[from, last_index]` (empty when `from` is past
    /// the end), for shipping to a follower.
    pub fn entries_from(&self, from: u64) -> Vec<LogEntry> {
        self.entries
            .iter()
            .filter(|e| e.index >= from)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_is_monotonic_from_one() {
        let mut log = ReplicatedLog::new();
        assert_eq!(log.first_index(), 1);
        assert_eq!(log.last_index(), 0);
        assert_eq!(log.append(1, b"a"), 1);
        assert_eq!(log.append(1, b"b"), 2);
        assert_eq!(log.append(2, b"c"), 3);
        assert_eq!(log.last_index(), 3);
        assert_eq!(log.last_term(), 2);
        assert_eq!(log.len(), 3);
    }

    #[test]
    fn entry_and_term_lookups_are_bounded() {
        let mut log = ReplicatedLog::new();
        log.append(1, b"a");
        log.append(1, b"b");
        assert_eq!(log.term_at(1), Some(1));
        assert_eq!(log.entry(2).unwrap().command, b"b");
        assert!(matches!(
            log.entry(3),
            Err(Error::IndexOutOfRange { index: 3, .. })
        ));
        assert!(!log.contains(0));
    }

    #[test]
    fn compaction_folds_a_prefix_into_the_snapshot() {
        let mut log = ReplicatedLog::new();
        for _ in 0..5 {
            log.append(1, b"x");
        }
        log.compact(3).unwrap();
        assert_eq!(log.snapshot_index(), 3);
        assert_eq!(log.snapshot_term(), 1);
        assert_eq!(log.first_index(), 4);
        assert_eq!(log.last_index(), 5);
        assert_eq!(log.len(), 2);
        // The compacted index still reports its term via the snapshot boundary.
        assert_eq!(log.term_at(3), Some(1));
        // But its entry is gone.
        assert!(log.entry(3).is_err());
        // A no-op compaction is accepted; compaction past the end is not.
        log.compact(3).unwrap();
        assert!(log.compact(6).is_err());
    }

    #[test]
    fn entries_from_returns_the_retained_tail() {
        let mut log = ReplicatedLog::new();
        for _ in 0..4 {
            log.append(1, b"x");
        }
        let tail = log.entries_from(3);
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].index, 3);
        assert!(log.entries_from(99).is_empty());
    }

    #[test]
    fn truncate_drops_a_divergent_suffix_but_not_the_snapshot() {
        let mut log = ReplicatedLog::new();
        for _ in 0..5 {
            log.append(1, b"x");
        }
        log.compact(2).unwrap();
        log.truncate_from(4).unwrap();
        assert_eq!(log.last_index(), 3);
        assert!(log.truncate_from(1).is_err());
    }
}
