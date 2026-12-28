//! Integration tests for the database layer.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, DbError, Migration, Value};

/// A database in a temporary directory, removed when the guard drops.
struct TempDb {
    db: Database,
    _dir: tempfile::TempDir,
    path: PathBuf,
}

async fn temp_db() -> TempDb {
    let dir = tempfile::tempdir().expect("create temp dir");
    let path = dir.path().join("test.db");
    let config = DatabaseConfig {
        path: path.clone(),
        ..Default::default()
    };
    let db = Database::open(&config).await.expect("open database");
    TempDb {
        db,
        _dir: dir,
        path,
    }
}

async fn reopen(path: &Path) -> Database {
    let config = DatabaseConfig {
        path: path.to_path_buf(),
        ..Default::default()
    };
    Database::open(&config).await.expect("reopen database")
}

async fn seed(db: &Database) {
    db.migrate(vec![Migration {
        version: 1,
        name: "seed".into(),
        sql: "CREATE TABLE parent(id TEXT PRIMARY KEY, n INTEGER NOT NULL);
              CREATE TABLE child(
                  id TEXT PRIMARY KEY,
                  parent_id TEXT NOT NULL REFERENCES parent(id)
              );
              CREATE UNIQUE INDEX parent_n ON parent(n);"
            .into(),
    }])
    .await
    .expect("seed migration applies");
}

#[tokio::test]
async fn create_read_update_delete() {
    let t = temp_db().await;
    seed(&t.db).await;

    let inserted =
        t.db.execute(
            "INSERT INTO parent(id, n) VALUES (?1, ?2)",
            vec!["a".into(), 1i64.into()],
        )
        .await
        .expect("insert");
    assert_eq!(inserted, 1);

    let rows =
        t.db.query("SELECT id, n FROM parent WHERE id = ?1", vec!["a".into()])
            .await
            .expect("select");
    assert_eq!(rows.len(), 1);
    let row = rows.first().expect("one row");
    assert_eq!(row.column("id").unwrap(), &Value::Text("a".into()));
    assert_eq!(row.column("n").unwrap(), &Value::Integer(1));
    assert_eq!(rows.columns(), &["id".to_owned(), "n".to_owned()]);

    let updated =
        t.db.execute(
            "UPDATE parent SET n = ?1 WHERE id = ?2",
            vec![42i64.into(), "a".into()],
        )
        .await
        .expect("update");
    assert_eq!(updated, 1);

    let rows =
        t.db.query("SELECT n FROM parent", Vec::new())
            .await
            .expect("select");
    assert_eq!(rows.first().unwrap().at(0).unwrap(), &Value::Integer(42));

    let deleted =
        t.db.execute("DELETE FROM parent WHERE id = ?1", vec!["a".into()])
            .await
            .expect("delete");
    assert_eq!(deleted, 1);
    assert!(
        t.db.query("SELECT * FROM parent", Vec::new())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn all_storage_classes_round_trip() {
    let t = temp_db().await;
    t.db.migrate(vec![Migration {
        version: 1,
        name: "kinds".into(),
        sql: "CREATE TABLE kinds(i INTEGER, r REAL, t TEXT, b BLOB, n TEXT)".into(),
    }])
    .await
    .unwrap();

    t.db.execute(
        "INSERT INTO kinds(i, r, t, b, n) VALUES (?1, ?2, ?3, ?4, ?5)",
        vec![
            Value::Integer(-9_007_199_254_740_993),
            Value::Real(0.1 + 0.2),
            Value::Text("héllo 🌍".into()),
            Value::Blob(vec![0, 1, 2, 255]),
            Value::Null,
        ],
    )
    .await
    .expect("insert all kinds");

    let rows =
        t.db.query("SELECT i, r, t, b, n FROM kinds", Vec::new())
            .await
            .unwrap();
    let row = rows.first().unwrap();
    assert_eq!(
        row.column("i").unwrap(),
        &Value::Integer(-9_007_199_254_740_993)
    );
    assert_eq!(row.column("r").unwrap(), &Value::Real(0.1 + 0.2));
    assert_eq!(row.column("t").unwrap(), &Value::Text("héllo 🌍".into()));
    assert_eq!(row.column("b").unwrap(), &Value::Blob(vec![0, 1, 2, 255]));
    assert!(row.column("n").unwrap().is_null());
}

#[tokio::test]
async fn unique_constraint_is_reported_as_a_constraint_error() {
    let t = temp_db().await;
    seed(&t.db).await;

    t.db.execute("INSERT INTO parent(id,n) VALUES ('a', 1)", Vec::new())
        .await
        .unwrap();
    let error =
        t.db.execute("INSERT INTO parent(id,n) VALUES ('b', 1)", Vec::new())
            .await
            .expect_err("duplicate n violates the unique index");

    assert!(
        error.is_constraint(),
        "expected a constraint error, got {error:?}"
    );
    assert!(!error.is_busy());
}

#[tokio::test]
async fn foreign_keys_are_enforced_on_every_connection() {
    let t = temp_db().await;
    seed(&t.db).await;

    let error =
        t.db.execute(
            "INSERT INTO child(id, parent_id) VALUES ('c', 'missing')",
            Vec::new(),
        )
        .await
        .expect_err("foreign key must be enforced");
    assert!(error.is_constraint(), "got {error:?}");

    // Readers must see the same pragma state as the writer.
    let fk: i64 =
        t.db.query("PRAGMA foreign_keys", Vec::new())
            .await
            .unwrap()
            .first()
            .unwrap()
            .at(0)
            .unwrap()
            .as_integer()
            .unwrap();
    assert_eq!(fk, 1, "readers must also enforce foreign keys");
}

#[tokio::test]
async fn transaction_commits_on_success() {
    let t = temp_db().await;
    seed(&t.db).await;

    let total =
        t.db.transaction(|tx| {
            tx.execute("INSERT INTO parent(id,n) VALUES ('a', 1)", &[])?;
            tx.execute("INSERT INTO parent(id,n) VALUES ('b', 2)", &[])?;
            Ok(tx
                .query("SELECT count(*) FROM parent", &[])?
                .first()
                .unwrap()
                .at(0)
                .unwrap()
                .as_integer()
                .unwrap())
        })
        .await
        .expect("transaction commits");

    assert_eq!(total, 2);
    let rows =
        t.db.query("SELECT count(*) FROM parent", Vec::new())
            .await
            .unwrap();
    assert_eq!(rows.first().unwrap().at(0).unwrap().as_integer(), Some(2));
}

#[tokio::test]
async fn transaction_rolls_back_on_error() {
    let t = temp_db().await;
    seed(&t.db).await;

    let error =
        t.db.transaction(|tx| {
            tx.execute("INSERT INTO parent(id,n) VALUES ('a', 1)", &[])?;
            // Violates the unique index on n.
            tx.execute("INSERT INTO parent(id,n) VALUES ('b', 1)", &[])?;
            Ok(())
        })
        .await
        .expect_err("second insert fails");
    assert!(error.is_constraint(), "got {error:?}");

    let rows =
        t.db.query("SELECT count(*) FROM parent", Vec::new())
            .await
            .unwrap();
    assert_eq!(
        rows.first().unwrap().at(0).unwrap().as_integer(),
        Some(0),
        "the first insert must not survive the failed transaction",
    );
}

#[tokio::test]
async fn concurrent_writers_do_not_lose_rows() {
    let t = temp_db().await;
    seed(&t.db).await;

    let mut handles = Vec::new();
    for worker in 0..8 {
        let db = t.db.clone();
        handles.push(tokio::spawn(async move {
            for i in 0..50 {
                db.execute(
                    "INSERT INTO parent(id,n) VALUES (?1, ?2)",
                    vec![
                        format!("w{worker}-{i}").into(),
                        Value::Integer(worker * 1000 + i),
                    ],
                )
                .await
                .expect("writes are serialised, not rejected");
            }
        }));
    }
    for handle in handles {
        handle.await.expect("worker finishes");
    }

    let rows =
        t.db.query("SELECT count(*) FROM parent", Vec::new())
            .await
            .unwrap();
    assert_eq!(rows.first().unwrap().at(0).unwrap().as_integer(), Some(400));
}

#[tokio::test]
async fn concurrent_readers_run_during_writes() {
    let t = temp_db().await;
    seed(&t.db).await;
    t.db.execute("INSERT INTO parent(id,n) VALUES ('a', 1)", Vec::new())
        .await
        .unwrap();

    let writer = {
        let db = t.db.clone();
        tokio::spawn(async move {
            // Starts at 2: the seed row already occupies n = 1, and the index
            // on n is unique.
            for i in 2..100 {
                db.execute(
                    "INSERT INTO parent(id,n) VALUES (?1, ?2)",
                    vec![format!("w{i}").into(), Value::Integer(i)],
                )
                .await
                .unwrap();
            }
        })
    };

    let mut readers = Vec::new();
    for _ in 0..4 {
        let db = t.db.clone();
        readers.push(tokio::spawn(async move {
            for _ in 0..50 {
                db.query("SELECT count(*) FROM parent", Vec::new())
                    .await
                    .expect("readers are never blocked out in WAL mode");
            }
        }));
    }

    writer.await.unwrap();
    for reader in readers {
        reader.await.unwrap();
    }
}

#[tokio::test]
async fn data_survives_reopen() {
    let t = temp_db().await;
    seed(&t.db).await;
    t.db.execute("INSERT INTO parent(id,n) VALUES ('kept', 7)", Vec::new())
        .await
        .unwrap();
    t.db.close().await;
    drop(t.db);

    let reopened = reopen(&t.path).await;
    let rows = reopened
        .query("SELECT n FROM parent WHERE id = 'kept'", Vec::new())
        .await
        .unwrap();
    assert_eq!(rows.first().unwrap().at(0).unwrap().as_integer(), Some(7));
}

#[tokio::test]
async fn invalid_sql_is_a_query_error_not_a_panic() {
    let t = temp_db().await;
    let error =
        t.db.query("SELECT FROM WHERE", Vec::new())
            .await
            .expect_err("malformed sql");
    assert!(matches!(error, DbError::Query(_)), "got {error:?}");
    assert!(!error.is_constraint());

    let error =
        t.db.query("SELECT * FROM no_such_table", Vec::new())
            .await
            .expect_err("no table");
    assert!(matches!(error, DbError::Query(_)), "got {error:?}");
}

#[tokio::test]
async fn an_external_write_lock_times_out_as_busy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.db");
    let config = DatabaseConfig {
        path: path.clone(),
        busy_timeout_ms: 150,
        ..Default::default()
    };
    let db = Database::open(&config).await.unwrap();
    db.migrate(vec![Migration {
        version: 1,
        name: "t".into(),
        sql: "CREATE TABLE t(id INTEGER PRIMARY KEY)".into(),
    }])
    .await
    .unwrap();

    // Simulate a separate process holding the write lock: a second independent
    // handle begins an exclusive transaction and keeps it open.
    let blocker = Database::open(&config).await.unwrap();
    let (released_tx, released_rx) = tokio::sync::oneshot::channel::<()>();
    let (holding_tx, holding_rx) = tokio::sync::oneshot::channel::<()>();
    let blocker_task = tokio::spawn(async move {
        blocker
            .transaction(move |tx| {
                tx.execute("INSERT INTO t(id) VALUES (1)", &[])?;
                let _ = holding_tx.send(());
                // Hold the write lock until the main test has had its turn.
                let _ = released_rx.blocking_recv();
                Ok(())
            })
            .await
            .unwrap();
    });

    holding_rx.await.expect("blocker holds the lock");
    let error = db
        .execute("INSERT INTO t(id) VALUES (2)", Vec::new())
        .await
        .expect_err("the write lock is held elsewhere");
    assert!(error.is_busy(), "expected a busy error, got {error:?}");

    let _ = released_tx.send(());
    blocker_task.await.unwrap();
}
