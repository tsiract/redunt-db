//! ReduntDB single-node database process (WS6/M6).
//!
//! This crate is the Phase 0 single-node ReduntDB: it composes the M1–M5
//! subsystems (storage, transactions, indexes, query execution) behind a small
//! wire protocol and a shard-per-core runtime (ADR-008). It is exposed as a
//! library so the wire protocol and the [`runtime::Server`] can be driven by
//! integration tests and, later, a client; the `redunt-server` binary in
//! `main.rs` is a thin wrapper over [`runtime::serve`].
//!
//! ## Scope (Phase 1 / P1.1)
//!
//! Records, transactions, flat queries, table registration, **index DDL**, and
//! **projection DDL** are wired end to end. A table plans against the indexes
//! its DDL installed, and each committed write maintains every `READY`
//! projection over the durable change feed. Distributed routing, replication,
//! and clustering remain later milestones (P1.2+); nothing here pretends to
//! provide them.

pub mod auth;
pub mod cluster;
pub mod config;
pub mod logging;
pub mod node;
pub mod observability;
pub mod pool;
pub mod protocol;
pub mod runtime;
pub mod shard;
pub mod tls;
