//! The schema guard: defaults ForgeDB refuses because it cannot store them.
//!
//! See ADR-0022. The failure this prevents is not a crash but a wrong answer,
//! so the tests assert on *which* columns are reported and that the message
//! carries the replacement.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration};

/// Opens a temporary database with `sql` applied and checks its schema.
async fn problems_in(sql: &str) -> Vec<forgedb_sql::SchemaProblem> {
    let dir = tempfile::tempdir().unwrap();
    let config = DatabaseConfig {
        path: dir.path().join("g.db"),
        ..Default::default()
    };
    let database = Database::open(&config).await.unwrap();
    database
        .migrate(vec![Migration {
            version: 1,
            name: "fixture".into(),
            sql: sql.to_owned(),
        }])
        .await
        .unwrap();
    let schema = database.schema().await.unwrap();
    database.close().await;
    forgedb_sql::check_schema(&schema)
}

#[tokio::test]
async fn current_timestamp_on_a_timestamp_column_is_refused_with_the_replacement() {
    let problems = problems_in(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, at TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP);",
    )
    .await;

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].table, "a");
    assert_eq!(problems[0].column, "at");
    assert!(
        problems[0].detail.contains("strftime"),
        "the message must carry the replacement, not just the complaint: {}",
        problems[0].detail,
    );
    // The rendered form is what an operator reads at startup.
    let rendered = problems[0].to_string();
    assert!(rendered.starts_with("a.at has DEFAULT"), "{rendered}");
}

#[tokio::test]
async fn the_sanctioned_spelling_passes() {
    let problems = problems_in(&format!(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, at TIMESTAMPTZ DEFAULT {});",
        forgedb_sql::CANONICAL_NOW
    ))
    .await;
    assert!(problems.is_empty(), "{problems:?}");
}

#[tokio::test]
async fn a_literal_timestamp_default_passes() {
    let problems = problems_in(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, \
         at TIMESTAMPTZ DEFAULT '1999-01-01T00:00:00.000000+00:00');",
    )
    .await;
    assert!(problems.is_empty(), "{problems:?}");
}

#[tokio::test]
async fn current_date_is_right_for_a_date_and_wrong_for_a_timestamp() {
    // CURRENT_DATE already yields YYYY-MM-DD, which is what a DATE stores.
    let fine =
        problems_in("CREATE TABLE a (id INTEGER PRIMARY KEY, d DATE DEFAULT CURRENT_DATE);").await;
    assert!(fine.is_empty(), "{fine:?}");

    // On a timestamp column it stores only the date half.
    let broken = problems_in(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, at TIMESTAMPTZ DEFAULT CURRENT_DATE);",
    )
    .await;
    assert_eq!(broken.len(), 1, "{broken:?}");

    // And a timestamp on a DATE column stores a time nobody asked for.
    let also_broken =
        problems_in("CREATE TABLE a (id INTEGER PRIMARY KEY, d DATE DEFAULT CURRENT_TIMESTAMP);")
            .await;
    assert_eq!(also_broken.len(), 1, "{also_broken:?}");
}

#[tokio::test]
async fn defaults_on_other_types_are_left_alone() {
    let problems = problems_in(
        "CREATE TABLE a (
             id    INTEGER PRIMARY KEY,
             n     INTEGER DEFAULT 7,
             t     TEXT DEFAULT 'current_timestamp',
             b     BOOLEAN DEFAULT 1,
             blank TEXT
         );",
    )
    .await;
    assert!(
        problems.is_empty(),
        "a TEXT column may hold the words; only a timestamp column is constrained: {problems:?}",
    );
}

#[tokio::test]
async fn every_offending_column_is_reported_not_just_the_first() {
    // An operator fixing a schema wants the whole list, not one per restart.
    let problems = problems_in(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, x TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP);
         CREATE TABLE b (id INTEGER PRIMARY KEY, y TIMESTAMP DEFAULT CURRENT_TIMESTAMP);",
    )
    .await;

    assert_eq!(problems.len(), 2, "{problems:?}");
    let columns: Vec<String> = problems
        .iter()
        .map(|problem| format!("{}.{}", problem.table, problem.column))
        .collect();
    assert!(columns.contains(&"a.x".to_owned()), "{columns:?}");
    assert!(columns.contains(&"b.y".to_owned()), "{columns:?}");
}

#[tokio::test]
async fn forgedbs_own_tables_are_not_examined() {
    // They are invisible to the schema reader, so a guard change can never
    // make the server refuse to start over its own bookkeeping.
    let problems = problems_in("CREATE TABLE a (id INTEGER PRIMARY KEY);").await;
    assert!(problems.is_empty(), "{problems:?}");
}
