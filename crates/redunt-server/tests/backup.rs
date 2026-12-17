//! Operational backup/restore (WS10 / P1.4g).
//!
//! The filesystem-level round-trip and the crash-during-backup case are already
//! covered (`redunt-ops` unit tests, `tests/faults.rs`). This test proves the
//! **operational** promise instead: an operator can snapshot a *real instance's*
//! data directory and restore it into a fresh one, and the restored directory is
//! a **usable database**, not merely a byte-identical copy of some files.
//!
//! A real [`Shard`] — the very storage the server's runtime runs — writes a
//! table, an ordered index, and a maintained projection to disk; the shard is
//! then dropped, exactly as stopping an instance releases its files; the
//! directory is backed up through the same `redunt-ops` path the CLI uses and
//! restored into a fresh location; and a second shard reopened on the restored
//! directory must serve the same rows, index, and projection.

use std::path::Path;

use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
use redunt_core::Value;
use redunt_index::IndexKind;
use redunt_projection::{
    FieldOrigin, OutputField, ProjectionDefinition, ProjectionId, ProjectionKind,
};
use redunt_query::QueryLimits;
use redunt_server::protocol::{CmpOp, Request, Response, WireCmp};
use redunt_server::shard::{table_id_for, Shard};

/// Send `req` to the shard, refusing an error response (a driver bug, not a data
/// condition under test).
fn call(shard: &mut Shard, req: Request) -> Response {
    let resp = shard.handle(req);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "unexpected error response: {resp:?}"
    );
    resp
}

/// A row projection over `users`, carrying the user id and the `age` column — the
/// same definition the integrated DDL and fault tests use.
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

/// Write a real instance's worth of committed state into `dir`: a table, an
/// ordered index on `age`, and a maintained row projection holding two
/// materialized rows. The shard is dropped on return, so the directory is
/// quiescent for the backup — the operator has stopped the instance.
fn seed(dir: &Path) {
    let mut shard = Shard::open(dir, 0, QueryLimits::default()).expect("open live shard");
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
        Request::CreateIndex {
            table: "users".into(),
            index_id: 0,
            kind: IndexKind::Ordered,
            columns: vec![ColumnId(2)],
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
    // The second insert runs projection maintenance, converging it to two rows.
    let _ = call(
        &mut shard,
        Request::Insert {
            table: "users".into(),
            records: vec![vec![(ColumnId(2), Value::Int(20))]],
        },
    );
}

/// The count of rows matching `age == value`, plus the scan count that produced
/// them (an index-assisted scan counts 1).
fn query_age_eq(shard: &mut Shard, value: i64) -> (usize, usize) {
    match call(
        shard,
        Request::Query {
            table: "users".into(),
            predicate: vec![WireCmp {
                column: ColumnId(2),
                op: CmpOp::Eq,
                value: Some(Value::Int(value)),
            }],
            sort: vec![],
            limit: None,
            cursor: None,
        },
    ) {
        Response::Page(p) => (p.rows.len(), p.scanned),
        other => panic!("expected Page, got {other:?}"),
    }
}

/// Open a shard on `dir` and assert it serves the seeded instance: both rows via
/// the restored index, the index definition, and the converged projection.
fn assert_usable(dir: &Path) {
    let mut shard = Shard::open(dir, 0, QueryLimits::default()).expect("reopen shard");

    assert_eq!(query_age_eq(&mut shard, 10), (1, 1), "age=10 via the index");
    assert_eq!(query_age_eq(&mut shard, 20), (1, 1), "age=20 via the index");

    match call(
        &mut shard,
        Request::ListIndexes {
            table: "users".into(),
        },
    ) {
        Response::Indexes(ix) => {
            assert_eq!(ix.len(), 1, "one secondary index survived");
            assert_eq!(ix[0].kind, IndexKind::Ordered);
            assert_eq!(ix[0].columns, vec![ColumnId(2)]);
        }
        other => panic!("expected Indexes, got {other:?}"),
    }

    match call(&mut shard, Request::ListProjections) {
        Response::Projections(ps) => {
            assert_eq!(ps.len(), 1, "the maintained projection survived");
            assert_eq!(ps[0].name, "users_view");
            assert_eq!(ps[0].state, "READY");
            assert_eq!(ps[0].rows, 2, "both rows were materialized");
            assert_eq!(ps[0].pending_changes, 0, "no lag after the round trip");
        }
        other => panic!("expected Projections, got {other:?}"),
    }
}

/// Every regular file under `dir`, as `/`-separated paths relative to `dir`.
fn rel_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect(dir, dir, &mut out);
    out.sort();
    out
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let file_type = entry.file_type().unwrap();
        if file_type.is_dir() {
            collect(root, &path, out);
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("child of root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

/// Assert `a` and `b` hold exactly the same regular files with the same bytes.
fn assert_dirs_equal(a: &Path, b: &Path) {
    let a_files = rel_files(a);
    let b_files = rel_files(b);
    assert_eq!(
        a_files, b_files,
        "restored file set differs from the source"
    );
    for rel in &a_files {
        let a_bytes = std::fs::read(a.join(rel)).unwrap();
        let b_bytes = std::fs::read(b.join(rel)).unwrap();
        assert_eq!(a_bytes, b_bytes, "contents of {rel} differ after restore");
    }
}

#[test]
fn a_backup_of_a_real_instance_restores_into_a_usable_database() {
    let live = tempfile::tempdir().unwrap();
    seed(live.path());

    let store = tempfile::tempdir().unwrap();
    let archive = store.path().join("redunt-backup.bin");
    let backup = redunt_ops::backup_dir(live.path(), &archive).expect("backup");
    assert!(
        backup.files >= 1,
        "a real instance has at least one data file"
    );
    assert!(backup.bytes > 0, "the data file is non-empty");

    let restored = tempfile::tempdir().unwrap();
    let out = restored.path().join("instance");
    let restore = redunt_ops::restore_dir(&archive, &out).expect("restore");
    assert_eq!(restore.files, backup.files);
    assert_eq!(restore.bytes, backup.bytes);

    // The source instance and the restored copy are byte-for-byte identical.
    assert_dirs_equal(live.path(), &out);

    // And the restored directory is a database the server can open and serve.
    assert_usable(&out);
}

#[test]
fn a_backup_is_a_point_in_time_snapshot_of_the_instance() {
    let live = tempfile::tempdir().unwrap();
    seed(live.path());

    let store = tempfile::tempdir().unwrap();
    let archive = store.path().join("snap.bin");
    redunt_ops::backup_dir(live.path(), &archive).expect("backup");

    // Committed writes made *after* the snapshot...
    let mut shard = Shard::open(live.path(), 0, QueryLimits::default()).unwrap();
    let _ = call(
        &mut shard,
        Request::Insert {
            table: "users".into(),
            records: vec![vec![(ColumnId(2), Value::Int(30))]],
        },
    );
    drop(shard);

    // ...do not appear in the snapshot: the restore reflects the state at the
    // instant the backup was taken.
    let restored = tempfile::tempdir().unwrap();
    let out = restored.path().join("instance");
    redunt_ops::restore_dir(&archive, &out).expect("restore");
    let mut reopened = Shard::open(&out, 0, QueryLimits::default()).unwrap();
    assert_eq!(
        query_age_eq(&mut reopened, 30),
        (0, 0),
        "the post-snapshot row is absent from the restore"
    );
    assert_eq!(
        query_age_eq(&mut reopened, 10).0,
        1,
        "the snapshot row remains"
    );
}
