//! An in-memory [`StorageEngine`] backend (`BTreeMap` over `RwLock`).
//!
//! This backend is **not durable** — it is the simplest possible substrate used to
//! prove the trait boundary is swappable and to provide a non-durable upper bound
//! for comparison. It must never be compared against a durable backend as if both
//! had equivalent durability (`PLAN.md` §12.3).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use crate::engine::{RangeSpec, ReadView, Stats, StorageEngine, WriteBatch, WriteOp};
use crate::error::Result;

/// A non-durable, in-memory ordered key-value store.
#[derive(Default)]
pub struct MemoryStore {
    map: RwLock<BTreeMap<Vec<u8>, Vec<u8>>>,
    seq: AtomicU64,
}

impl MemoryStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        MemoryStore {
            map: RwLock::new(BTreeMap::new()),
            seq: AtomicU64::new(0),
        }
    }

    fn scan_map(map: &BTreeMap<Vec<u8>, Vec<u8>>, range: &RangeSpec) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        let iter: Box<dyn Iterator<Item = (&Vec<u8>, &Vec<u8>)>> = match &range.end {
            Some(end) => Box::new(map.range(range.start.clone()..end.clone())),
            None => Box::new(map.range(range.start.clone()..)),
        };
        for (k, v) in iter {
            if out.len() >= range.limit {
                break;
            }
            out.push((k.clone(), v.clone()));
        }
        out
    }
}

impl StorageEngine for MemoryStore {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let map = self.map.read().unwrap_or_else(|e| e.into_inner());
        Ok(map.get(key).cloned())
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let map = self.map.read().unwrap_or_else(|e| e.into_inner());
        Ok(Self::scan_map(&map, range))
    }

    fn commit(&self, batch: WriteBatch) -> Result<u64> {
        {
            let mut map = self.map.write().unwrap_or_else(|e| e.into_inner());
            for op in batch.iter() {
                match op {
                    WriteOp::Put(k, v) => {
                        map.insert(k.clone(), v.clone());
                    }
                    WriteOp::Delete(k) => {
                        map.remove(k);
                    }
                }
            }
        }
        Ok(self.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn snapshot(&self) -> Result<Box<dyn ReadView>> {
        let map = self.map.read().unwrap_or_else(|e| e.into_inner());
        Ok(Box::new(MemorySnapshot { map: map.clone() }))
    }

    fn stats(&self) -> Result<Stats> {
        let map = self.map.read().unwrap_or_else(|e| e.into_inner());
        let bytes = map
            .iter()
            .map(|(k, v)| (k.len() + v.len()) as u64)
            .sum::<u64>();
        Ok(Stats {
            entries: Some(map.len() as u64),
            bytes: Some(bytes),
        })
    }

    fn flush(&self) -> Result<()> {
        Ok(())
    }

    fn backend(&self) -> &'static str {
        "memory"
    }
}

/// A point-in-time copy of the in-memory map.
struct MemorySnapshot {
    map: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl ReadView for MemorySnapshot {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.map.get(key).cloned())
    }

    fn scan(&self, range: &RangeSpec) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        Ok(MemoryStore::scan_map(&self.map, range))
    }
}
