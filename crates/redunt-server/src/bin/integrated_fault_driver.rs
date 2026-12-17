//! Test-only crash-injection driver for the integrated fault harness (P1.2).
//!
//! This binary exists solely so `tests/faults.rs` can terminate a *real child
//! process* at a chosen point on the **integrated** single-node path — the
//! commit path with a live secondary index, the write path's projection
//! maintenance, and the operational backup path — and then verify, in a fresh
//! process, what the on-disk state looks like. It drives the real [`Shard`] and
//! `redunt-ops` components; it is not part of the library API and is never used
//! by production code.
//!
//! Usage:
//!
//! ```text
//! integrated_fault_driver <indexed|projection|backup> <dir> [archive]
//! ```
//!
//! If the environment variable `REDUNT_FAULT_POINT` names a fault point and the
//! build has the `fault-inject` feature enabled, the process `abort()`s at that
//! point (SIGABRT). Otherwise it performs the command and exits 0.

use std::path::PathBuf;
use std::process::ExitCode;

use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
use redunt_core::Value;
use redunt_index::IndexKind;
use redunt_projection::{
    FieldOrigin, OutputField, ProjectionDefinition, ProjectionId, ProjectionKind,
};
use redunt_query::QueryLimits;
use redunt_server::protocol::{Request, Response};
use redunt_server::shard::{table_id_for, Shard};

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("integrated_fault_driver error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// A row projection over `users`: one output row per user, carrying the user id
/// and the `age` column (column 2) — the same definition the DDL test uses.
fn users_row_projection(name: &str) -> Vec<u8> {
    ProjectionDefinition::builder(ProjectionId(0), name)
        .unwrap()
        .kind(ProjectionKind::Row)
        .anchor("users")
        .source("users", table_id_for("users"))
        .field(OutputField {
            name: "user_id".into(),
            ty: ColumnType::Uuid,
            nullable: false,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ID_COLUMN,
            },
        })
        .field(OutputField {
            name: "age".into(),
            ty: ColumnType::Int,
            nullable: true,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ColumnId(2),
            },
        })
        .primary_key(vec!["user_id".into()])
        .build()
        .unwrap()
        .encode()
}

/// Send `req` to the shard, panicking on an unexpected error (a driver bug, not
/// a data condition under test).
fn call(shard: &mut Shard, req: Request) -> Response {
    let resp = shard.handle(req);
    if let Response::Error { message, .. } = &resp {
        panic!("unexpected error response: {message}");
    }
    resp
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        return Err(
            "usage: integrated_fault_driver <indexed|projection|backup> <dir> [archive]".into(),
        );
    }
    let command = args[1].as_str();
    let dir = PathBuf::from(&args[2]);

    match command {
        // Create a table and an index on column 2, then insert one row. With
        // `REDUNT_FAULT_POINT` set the abort lands on the commit path while the
        // index update is in flight.
        "indexed" => {
            let mut shard = Shard::open(&dir, 0, QueryLimits::default())?;
            let _ = call(
                &mut shard,
                Request::CreateTable {
                    name: "users".into(),
                },
            );
            let _ = call(
                &mut shard,
                Request::CreateIndex {
                    table: "users".into(),
                    index_id: 0,
                    kind: IndexKind::Ordered,
                    columns: vec![ColumnId(2)],
                },
            );
            match call(
                &mut shard,
                Request::Insert {
                    table: "users".into(),
                    records: vec![vec![(ColumnId(2), Value::Int(42))]],
                },
            ) {
                Response::Inserted(ids) => println!("inserted {}", ids.len()),
                other => return Err(format!("unexpected insert response {other:?}").into()),
            }
        }
        // Create a table, seed one row, create and backfill a projection, then
        // insert a second row. With `REDUNT_FAULT_POINT=DuringProjectionMaintenance`
        // the abort lands after the second source commit is durable but before the
        // projection advances.
        "projection" => {
            let mut shard = Shard::open(&dir, 0, QueryLimits::default())?;
            let _ = call(
                &mut shard,
                Request::CreateTable {
                    name: "users".into(),
                },
            );
            let _ = call(
                &mut shard,
                Request::Insert {
                    table: "users".into(),
                    records: vec![vec![(ColumnId(2), Value::Int(10))]],
                },
            );
            let _ = call(
                &mut shard,
                Request::CreateProjection {
                    table: "users".into(),
                    definition: users_row_projection("users_view"),
                    build: true,
                },
            );
            let _ = call(
                &mut shard,
                Request::Insert {
                    table: "users".into(),
                    records: vec![vec![(ColumnId(2), Value::Int(20))]],
                },
            );
            println!("projection-inserted");
        }
        // Back up `dir` into `archive`. With `REDUNT_FAULT_POINT=DuringBackup`
        // the abort lands mid-archive, leaving a truncated container.
        "backup" => {
            let archive = args.get(3).ok_or("backup requires an <archive> path")?;
            let stats = redunt_ops::backup_dir(&dir, std::path::Path::new(archive))?;
            println!("backed up {} files ({} bytes)", stats.files, stats.bytes);
        }
        other => return Err(format!("unknown command {other}").into()),
    }
    Ok(())
}
