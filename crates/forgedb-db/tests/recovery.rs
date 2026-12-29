//! Durability and recovery.
//!
//! Everything here answers one question: *after something goes wrong, is the
//! data still right?* The cases are the ones that actually happen — a process
//! killed mid-write, a transaction abandoned, a database opened by two
//! processes at once — rather than simulated failures that only exercise the
//! error type.
//!
//! The honest limit: dropping a handle is **not** an unclean shutdown. SQLite
//! closes the connection in `Drop`, which checkpoints the WAL and leaves a
//! self-contained file — so the tests here prove durability across a handle
//! that was never explicitly closed, which is a weaker claim. A real killed
//! process is tested in `forgedb-cli/tests/cli.rs`, against a real server. A
//! power-loss test needs hardware this suite does not have, and no claim is
//! made about it.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration, Value};

fn config(path: &Path) -> DatabaseConfig {
    DatabaseConfig {
        path: path.to_path_buf(),
        ..Default::default()
    }
}

async fn open(path: &Path) -> Database {
    Database::open(&config(path)).await.expect("open database")
}

async fn seed(db: &Database) {
    db.migrate(vec![Migration {
        version: 1,
        name: "seed".into(),
        sql: "CREATE TABLE entries (id INTEGER PRIMARY KEY, body TEXT NOT NULL);".into(),
    }])
    .await
    .expect("seed applies");
}

async fn count(db: &Database) -> i64 {
    db.query("SELECT count(*) FROM entries", Vec::new())
        .await
        .unwrap()
        .first()
        .unwrap()
        .at(0)
        .unwrap()
        .as_integer()
        .unwrap()
}

/// Committed rows survive a handle dropped without `close`.
///
/// `Database::close` checkpoints and waits. This test deliberately skips it,
/// so recovery runs from whatever `Drop` left behind.
#[tokio::test]
async fn committed_rows_survive_a_handle_that_was_never_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("abrupt.db");

    {
        let db = open(&path).await;
        seed(&db).await;
        for n in 0..200 {
            db.execute(
                "INSERT INTO entries (id, body) VALUES (?1, ?2)",
                vec![Value::Integer(n), Value::Text(format!("row {n}"))],
            )
            .await
            .unwrap();
        }
        // No `db.close()`: the handle goes out of scope as it would if the
        // process had been killed here.
    }

    // SQLite checkpoints as it closes the connection, even in `Drop`, so the
    // file left behind is self-contained. Asserting it keeps the comment above
    // honest: this is *not* a crash, and the suite does not pretend otherwise.
    assert!(
        !dir.path().join("abrupt.db-wal").exists(),
        "SQLite checkpoints on close; a leftover WAL would mean it did not",
    );

    let db = open(&path).await;
    assert_eq!(
        count(&db).await,
        200,
        "every committed row must be recovered"
    );

    // And the recovered database is writable, not merely readable.
    db.execute(
        "INSERT INTO entries (id, body) VALUES (?1, ?2)",
        vec![Value::Integer(1000), Value::Text("after recovery".into())],
    )
    .await
    .unwrap();
    assert_eq!(count(&db).await, 201);
    db.close().await;
}

/// A transaction that fails leaves nothing behind, even across a reopen.
#[tokio::test]
async fn an_abandoned_transaction_leaves_no_trace_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.db");

    let db = open(&path).await;
    seed(&db).await;
    db.execute(
        "INSERT INTO entries (id, body) VALUES (1, 'committed')",
        Vec::new(),
    )
    .await
    .unwrap();

    let outcome: Result<(), forgedb_db::DbError> = db
        .transaction(|tx| {
            tx.execute(
                "INSERT INTO entries (id, body) VALUES (?1, ?2)",
                &[Value::Integer(2), Value::Text("doomed".into())],
            )?;
            // A constraint violation inside the transaction: the first insert
            // must go with it.
            tx.execute(
                "INSERT INTO entries (id, body) VALUES (?1, ?2)",
                &[Value::Integer(1), Value::Text("collides".into())],
            )?;
            Ok(())
        })
        .await;
    assert!(outcome.is_err(), "the transaction should have failed");

    assert_eq!(count(&db).await, 1, "the rollback must be immediate");
    drop(db);

    let db = open(&path).await;
    assert_eq!(count(&db).await, 1, "and must survive a reopen");
    db.close().await;
}

/// Migrations are atomic: a failing one leaves the schema untouched.
#[tokio::test]
async fn a_failed_migration_leaves_the_schema_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("migration.db");

    let db = open(&path).await;
    seed(&db).await;

    let outcome = db
        .migrate(vec![
            Migration {
                version: 1,
                name: "seed".into(),
                sql: "CREATE TABLE entries (id INTEGER PRIMARY KEY, body TEXT NOT NULL);".into(),
            },
            Migration {
                version: 2,
                name: "broken".into(),
                sql: "CREATE TABLE good (id INTEGER PRIMARY KEY);
                      CREATE TABLE bad (this is not valid sql at all;"
                    .into(),
            },
        ])
        .await;
    assert!(outcome.is_err(), "a broken migration must fail");

    // The half of the migration that *was* valid must not have survived.
    drop(db);
    let db = open(&path).await;
    let schema = db.schema().await.unwrap();
    assert!(
        schema.table("good").is_none(),
        "a migration must apply whole or not at all: {:?}",
        schema.table_names().collect::<Vec<_>>(),
    );
    assert!(schema.table("entries").is_some());

    let applied = db.applied_migrations().await.unwrap();
    assert_eq!(applied.len(), 1, "only the first migration is recorded");
    db.close().await;
}

/// Two handles on one file see each other's committed writes.
///
/// A second process — `forgedb status` while the server runs, say — must read
/// current data, not a stale snapshot.
#[tokio::test]
async fn a_second_handle_sees_committed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.db");

    let writer = open(&path).await;
    seed(&writer).await;

    let reader = open(&path).await;
    assert_eq!(count(&reader).await, 0);

    writer
        .execute(
            "INSERT INTO entries (id, body) VALUES (1, 'written elsewhere')",
            Vec::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        count(&reader).await,
        1,
        "a separate handle must see a committed row",
    );

    reader.close().await;
    writer.close().await;
}

/// Concurrent writers across two handles lose nothing.
///
/// Within one process ForgeDB serialises writes through a single connection.
/// Two handles are two connections, so this is real SQLite contention and the
/// busy timeout is what resolves it.
#[tokio::test]
async fn concurrent_writers_on_two_handles_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("contended.db");

    let first = open(&path).await;
    seed(&first).await;
    let second = open(&path).await;

    const EACH: i64 = 50;
    let a = {
        let db = first.clone();
        tokio::spawn(async move {
            for n in 0..EACH {
                db.execute(
                    "INSERT INTO entries (id, body) VALUES (?1, 'a')",
                    vec![Value::Integer(n)],
                )
                .await
                .unwrap();
            }
        })
    };
    let b = {
        let db = second.clone();
        tokio::spawn(async move {
            for n in 0..EACH {
                db.execute(
                    "INSERT INTO entries (id, body) VALUES (?1, 'b')",
                    vec![Value::Integer(1000 + n)],
                )
                .await
                .unwrap();
            }
        })
    };
    a.await.unwrap();
    b.await.unwrap();

    assert_eq!(
        count(&first).await,
        EACH * 2,
        "every insert from both handles must be present",
    );
    first.close().await;
    second.close().await;
}

/// Reopening after an unclean shutdown does not replay a migration.
///
/// The ledger is written in the same transaction as the migration's own
/// statements, so recovery cannot leave a migration applied-but-unrecorded
/// (which would re-run it and fail) or recorded-but-unapplied (which would
/// skip it silently).
#[tokio::test]
async fn migrations_are_not_replayed_after_an_unclean_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");

    let migrations = || {
        vec![Migration {
            version: 1,
            name: "seed".into(),
            sql: "CREATE TABLE entries (id INTEGER PRIMARY KEY, body TEXT NOT NULL);".into(),
        }]
    };

    {
        let db = open(&path).await;
        let report = db.migrate(migrations()).await.unwrap();
        assert_eq!(report.applied.len(), 1);
        // Dropped, not closed.
    }

    let db = open(&path).await;
    let report = db.migrate(migrations()).await.unwrap();
    assert!(
        report.applied.is_empty(),
        "the migration must not run a second time",
    );
    assert_eq!(report.already_applied, 1);
    db.close().await;
}
