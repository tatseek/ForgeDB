//! Integration tests for migration tracking.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, DbError, Migration};

async fn temp_db(dir: &tempfile::TempDir) -> Database {
    let config = DatabaseConfig {
        path: dir.path().join("m.db"),
        ..Default::default()
    };
    Database::open(&config).await.expect("open")
}

fn migration(version: i64, name: &str, sql: &str) -> Migration {
    Migration {
        version,
        name: name.to_owned(),
        sql: sql.to_owned(),
    }
}

#[tokio::test]
async fn migrations_apply_once_and_are_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;

    let first = db
        .migrate(vec![migration(
            1,
            "users",
            "CREATE TABLE users(id TEXT PRIMARY KEY)",
        )])
        .await
        .expect("first run");
    assert_eq!(first.applied.len(), 1);
    assert_eq!(first.already_applied, 0);
    assert!(first.changed());
    assert_eq!(first.applied[0].name, "users");
    assert!(!first.applied[0].applied_at.is_empty());

    // Re-running the same migration must be a no-op, not an error.
    let second = db
        .migrate(vec![migration(
            1,
            "users",
            "CREATE TABLE users(id TEXT PRIMARY KEY)",
        )])
        .await
        .expect("second run");
    assert!(second.applied.is_empty());
    assert_eq!(second.already_applied, 1);
    assert!(!second.changed());

    let recorded = db.applied_migrations().await.unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].version, 1);
}

#[tokio::test]
async fn migrations_apply_in_version_order() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;

    // Deliberately out of order: the runner must sort before applying, or the
    // foreign key in version 2 would reference a table that does not exist yet.
    db.migrate(vec![
        migration(1, "parent", "CREATE TABLE parent(id TEXT PRIMARY KEY)"),
        migration(
            2,
            "child",
            "CREATE TABLE child(id TEXT PRIMARY KEY, p TEXT REFERENCES parent(id))",
        ),
    ])
    .await
    .expect("ordered application");

    let recorded = db.applied_migrations().await.unwrap();
    assert_eq!(
        recorded.iter().map(|m| m.version).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[tokio::test]
async fn editing_an_applied_migration_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;

    db.migrate(vec![migration(
        1,
        "users",
        "CREATE TABLE users(id TEXT PRIMARY KEY)",
    )])
    .await
    .unwrap();

    let error = db
        .migrate(vec![migration(
            1,
            "users",
            "CREATE TABLE users(id TEXT PRIMARY KEY, extra TEXT)",
        )])
        .await
        .expect_err("editing an applied migration must fail");

    match error {
        DbError::MigrationDrift { version, ref name } => {
            assert_eq!(version, 1);
            assert_eq!(name, "users");
        }
        other => panic!("expected MigrationDrift, got {other:?}"),
    }
}

#[tokio::test]
async fn a_failing_migration_rolls_back_entirely() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;

    let error = db
        .migrate(vec![migration(
            1,
            "broken",
            "CREATE TABLE good(id TEXT); CREATE TABLE bad(;",
        )])
        .await
        .expect_err("malformed sql fails");
    assert!(matches!(error, DbError::Migration { .. }), "got {error:?}");

    // The valid statement that preceded the failure must not survive.
    let schema = db.schema().await.unwrap();
    assert!(
        schema.table("good").is_none(),
        "a failed migration must leave no partial schema"
    );
    assert!(db.applied_migrations().await.unwrap().is_empty());
}

#[tokio::test]
async fn migrations_load_from_a_directory_and_skip_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let migrations = dir.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    std::fs::write(
        migrations.join("0002_second.sql"),
        "CREATE TABLE second(id TEXT PRIMARY KEY)",
    )
    .unwrap();
    std::fs::write(
        migrations.join("0001_first.sql"),
        "CREATE TABLE first(id TEXT PRIMARY KEY)",
    )
    .unwrap();
    std::fs::write(migrations.join("README.md"), "not a migration").unwrap();

    let db = temp_db(&dir).await;
    let report = db
        .migrate_from_dir(&migrations)
        .await
        .expect("directory applies");
    assert_eq!(report.applied.len(), 2);
    assert_eq!(
        report.applied[0].name, "first",
        "lower version applies first"
    );
    assert_eq!(report.applied[1].name, "second");

    let schema = db.schema().await.unwrap();
    assert!(schema.table("first").is_some());
    assert!(schema.table("second").is_some());
}

#[tokio::test]
async fn a_missing_migrations_directory_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;
    let report = db
        .migrate_from_dir(&dir.path().join("absent"))
        .await
        .expect("no error");
    assert!(report.applied.is_empty());
}

#[tokio::test]
async fn duplicate_versions_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let migrations = dir.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    std::fs::write(migrations.join("0001_one.sql"), "CREATE TABLE one(id TEXT)").unwrap();
    std::fs::write(migrations.join("0001_two.sql"), "CREATE TABLE two(id TEXT)").unwrap();

    let db = temp_db(&dir).await;
    let error = db
        .migrate_from_dir(&migrations)
        .await
        .expect_err("ambiguous order");
    assert!(matches!(error, DbError::Migration { .. }), "got {error:?}");
}

#[tokio::test]
async fn badly_named_migration_files_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let migrations = dir.path().join("migrations");
    std::fs::create_dir(&migrations).unwrap();
    std::fs::write(migrations.join("no_version_prefix.sql"), "SELECT 1").unwrap();

    let db = temp_db(&dir).await;
    let error = db
        .migrate_from_dir(&migrations)
        .await
        .expect_err("bad name");
    assert!(matches!(error, DbError::Migration { .. }), "got {error:?}");
}

#[tokio::test]
async fn internal_tables_are_hidden_from_the_schema() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;
    db.migrate(vec![migration(
        1,
        "users",
        "CREATE TABLE users(id TEXT PRIMARY KEY)",
    )])
    .await
    .unwrap();

    let schema = db.schema().await.unwrap();
    assert_eq!(schema.table_names().collect::<Vec<_>>(), vec!["users"]);
    assert!(
        schema.table("_forgedb_migrations").is_none(),
        "ForgeDB's own bookkeeping must not be reachable through the schema",
    );
}

#[tokio::test]
async fn schema_reports_column_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let db = temp_db(&dir).await;
    db.migrate(vec![migration(
        1,
        "people",
        "CREATE TABLE people(
            id    TEXT PRIMARY KEY,
            name  TEXT NOT NULL,
            email TEXT,
            tier  TEXT NOT NULL DEFAULT 'free'
        )",
    )])
    .await
    .unwrap();

    let schema = db.schema().await.unwrap();
    let table = schema.table("people").expect("table exists");
    assert_eq!(table.columns().len(), 4);

    let id = table.column("id").unwrap();
    assert!(id.primary_key());
    assert_eq!(id.declared_type(), "TEXT");

    let name = table.column("name").unwrap();
    assert!(name.not_null());
    assert!(!name.has_default());
    assert!(
        !name.is_optional(),
        "a NOT NULL column with no default must be supplied"
    );

    assert!(
        table.column("email").unwrap().is_optional(),
        "nullable columns are optional"
    );
    assert!(
        table.column("tier").unwrap().is_optional(),
        "defaulted columns are optional"
    );
    assert!(table.column("nope").is_none());
}
