//! ReduntDB single-node database process (WS6/M6).
//!
//! This crate is the Phase 0 single-node ReduntDB: it composes the M1–M5
//! subsystems (storage, transactions, indexes, query execution) behind a small
//! wire protocol and a shard-per-core runtime (ADR-008). It is exposed as a
//! library so the wire protocol and the [`runtime::Server`] can be driven by
//! integration tests and, later, a client; the `redunt-server` binary in
//! `main.rs` is a thin wrapper over [`runtime::serve`].
//!
//! ## Scope (Phase 0 / M6)
//!
//! Records, transactions, flat queries, and table registration are wired end to
//! end. Distributed routing, replication, clustering, and index/projection DDL
//! over the wire are later milestones (M7–M10); nothing here pretends to provide
//! them.

pub mod config;
pub mod observability;
pub mod protocol;
pub mod runtime;
pub mod shard;
