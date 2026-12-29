//! The migration, run against a real PostgreSQL server.
//!
//! These tests need a server. Set `FORGEDB_TEST_POSTGRES_URL` to a connection
//! string for an account that may create databases; `scripts/postgres-test.sh`
//! starts a suitable container. Without it each test **skips with a printed
//! reason** rather than passing quietly: a compatibility claim that silently
//! stops being tested is worse than no claim.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration};
use forgedb_migrate::{MigrateError, Options};
use tokio_postgres::NoTls;

/// The environment variable naming a server to test against.
const URL_ENV: &str = "FORGEDB_TEST_POSTGRES_URL";

/// A disposable PostgreSQL database, dropped when the test ends.
struct Scratch {
    url: String,
    admin: String,
    name: String,
}

impl Scratch {
    /// Creates a database named after the test, or reports why it cannot.
    async fn create(test: &str) -> Option<Self> {
        let Ok(admin) = std::env::var(URL_ENV) else {
            eprintln!(
                "SKIPPED {test}: {URL_ENV} is not set, so there is no PostgreSQL server to \
                 migrate into. Run scripts/postgres-test.sh to start one."
            );
            return None;
        };

        let name = format!("forgedb_test_{test}");
        let (client, connection) = match tokio_postgres::connect(&admin, NoTls).await {
            Ok(pair) => pair,
            Err(error) => {
                eprintln!("SKIPPED {test}: {URL_ENV} is set but unreachable: {error}");
                return None;
            }
        };
        tokio::spawn(async move {
            let _ = connection.await;
        });

        client
            .batch_execute(&format!("DROP DATABASE IF EXISTS \"{name}\""))
            .await
            .expect("drop any leftover database");
        client
            .batch_execute(&format!("CREATE DATABASE \"{name}\""))
            .await
            .expect("create the scratch database");

        Some(Self {
            url: replace_database(&admin, &name),
            admin,
            name,
        })
    }

    /// A client connected to the scratch database.
    async fn client(&self) -> tokio_postgres::Client {
        let (client, connection) = tokio_postgres::connect(&self.url, NoTls)
            .await
            .expect("connect to the scratch db");
        tokio::spawn(async move {
            let _ = connection.await;
        });
        client
    }

    /// Drops the scratch database.
    async fn drop_now(&self) {
        let Ok((client, connection)) = tokio_postgres::connect(&self.admin, NoTls).await else {
            return;
        };
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let _ = client
            .batch_execute(&format!(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{}';
                 DROP DATABASE IF EXISTS \"{}\"",
                self.name, self.name
            ))
            .await;
    }
}

/// Swaps the database name in a connection string.
fn replace_database(url: &str, name: &str) -> String {
    let (head, tail) = url.split_once("://").unwrap_or(("", url));
    let (authority, rest) = tail.split_once('/').unwrap_or((tail, ""));
    let query = rest
        .split_once('?')
        .map(|(_, query)| format!("?{query}"))
        .unwrap_or_default();
    format!("{head}://{authority}/{name}{query}")
}

/// Opens a temporary source database with `sql` applied.
async fn source(sql: &str) -> (Database, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = DatabaseConfig {
        path: dir.path().join("source.db"),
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
    (database, dir)
}

/// A schema exercising every supported type and every structural feature.
const FIXTURE_SCHEMA: &str = "
CREATE TABLE authors (
    id    UUID PRIMARY KEY,
    name  TEXT NOT NULL UNIQUE,
    bio   TEXT
);

CREATE TABLE books (
    id        INTEGER PRIMARY KEY,
    author    UUID NOT NULL REFERENCES authors(id) ON DELETE CASCADE,
    title     TEXT NOT NULL,
    published DATE,
    added     TIMESTAMPTZ,
    rating    DOUBLE PRECISION,
    in_print  BOOLEAN NOT NULL DEFAULT 1,
    metadata  JSONB,
    notes     JSON,
    cover     BYTEA,
    pages     BIGINT
);

CREATE INDEX books_by_title ON books (title);

CREATE TABLE memberships (
    team   BIGINT NOT NULL,
    person BIGINT NOT NULL,
    joined TIMESTAMPTZ,
    PRIMARY KEY (team, person)
);

CREATE TABLE \"od\"\"d\" (\"we\"\"ird\" TEXT);
";

#[tokio::test]
async fn a_representative_database_migrates_and_verifies() {
    let Some(scratch) = Scratch::create("representative").await else {
        return;
    };

    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    seed(&database).await;

    let report = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .expect("the migration runs");

    assert!(report.applied);
    assert!(
        report.unsupported.is_empty(),
        "nothing in the fixture should be unsupported: {:?}",
        report.unsupported,
    );
    assert!(report.succeeded(), "{}", report.render());

    for table in &report.tables {
        let check = table
            .verification
            .as_ref()
            .unwrap_or_else(|| panic!("{} was not verified", table.table));
        assert!(check.passed, "{}: {:?}", table.table, check.failure);
        assert_eq!(check.source_rows, check.target_rows, "{}", table.table);
        assert_eq!(check.source_digest, check.target_digest, "{}", table.table);
    }

    // 2 authors + 3 books + 2 memberships + 2 unkeyed rows.
    assert_eq!(report.rows_copied(), 9, "{}", report.render());
    assert_eq!(report.foreign_keys_added, 1);
    assert!(report.indexes_created >= 1);

    // The ordered digest for a keyed table, the order-independent one for the
    // table with no primary key.
    let keyed = report.tables.iter().find(|t| t.table == "books").unwrap();
    assert!(keyed.verification.as_ref().unwrap().ordered);
    let unkeyed = report.tables.iter().find(|t| t.table == "od\"d").unwrap();
    assert!(!unkeyed.verification.as_ref().unwrap().ordered);

    // Spot checks against the target itself, independent of the digest.
    let client = scratch.client().await;
    let row = client
        .query_one(
            "SELECT title, rating, in_print, cover, metadata::text, published::text
             FROM books WHERE id = 1",
            &[],
        )
        .await
        .unwrap();
    let title: String = row.get(0);
    let rating: f64 = row.get(1);
    let in_print: bool = row.get(2);
    let cover: Vec<u8> = row.get(3);
    let published: String = row.get(5);

    assert_eq!(title, "Hyperion");
    assert_eq!(
        rating.to_bits(),
        (0.1_f64 + 0.2).to_bits(),
        "the float survived exactly"
    );
    assert!(in_print, "a boolean arrived as a boolean, not as 1");
    assert_eq!(cover, vec![0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(published, "1989-05-26");

    let zoned: String = client
        .query_one(
            "SELECT to_json(added) #>> '{}' FROM books WHERE id = 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(zoned, "1989-05-26T12:00:00+00:00");

    scratch.drop_now().await;
}

#[tokio::test]
async fn an_identity_column_continues_from_where_the_source_left_off() {
    let Some(scratch) = Scratch::create("identity").await else {
        return;
    };

    let (database, _dir) =
        source("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL);").await;
    database
        .execute(
            "INSERT INTO notes (id, body) VALUES (1, 'one'), (7, 'seven'), (42, 'forty-two')",
            Vec::new(),
        )
        .await
        .unwrap();

    let report = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .expect("the migration runs");
    assert!(report.succeeded(), "{}", report.render());

    // Without the sequence being advanced this insert collides with id 1.
    let client = scratch.client().await;
    let assigned: i64 = client
        .query_one("INSERT INTO notes (body) VALUES ('next') RETURNING id", &[])
        .await
        .expect("an insert that omits the key must work")
        .get(0);
    assert_eq!(
        assigned, 43,
        "the sequence must continue past the imported rows"
    );

    scratch.drop_now().await;
}

#[tokio::test]
async fn foreign_keys_are_enforced_on_the_target() {
    let Some(scratch) = Scratch::create("foreign_keys").await else {
        return;
    };

    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    seed(&database).await;
    forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .unwrap();

    let client = scratch.client().await;
    let orphan = client
        .execute(
            "INSERT INTO books (id, author, title) \
             VALUES (99, '00000000-0000-0000-0000-000000000000', 'Nowhere')",
            &[],
        )
        .await;
    assert!(
        orphan.is_err(),
        "the constraint was created but is not enforcing anything"
    );

    scratch.drop_now().await;
}

#[tokio::test]
async fn unsupported_objects_stop_the_migration_by_default() {
    let Some(scratch) = Scratch::create("unsupported").await else {
        return;
    };

    let (database, _dir) = source(
        "CREATE TABLE prices (id INTEGER PRIMARY KEY, amount NUMERIC(10,2));
         CREATE TABLE plain (id INTEGER PRIMARY KEY, label TEXT);",
    )
    .await;

    let error = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .expect_err("a column with no mapping must stop the migration");
    assert!(
        matches!(error, MigrateError::Unsupported { count: 1 }),
        "{error:?}"
    );

    // Nothing was created: the refusal happens before anything is applied.
    let client = scratch.client().await;
    let exists: bool = client
        .query_one("SELECT to_regclass('\"plain\"') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(
        !exists,
        "a refused migration must not have created the tables that did map"
    );

    // With the flag, it proceeds and the report says what was left behind.
    let options = Options {
        allow_unsupported: true,
        ..Default::default()
    };
    let report = forgedb_migrate::migrate(&database, &scratch.url, &options)
        .await
        .unwrap();
    assert!(report.applied);
    assert_eq!(report.unsupported.len(), 1);
    assert_eq!(report.unsupported[0].object, "prices.amount");
    assert!(
        !report.succeeded(),
        "an incomplete migration is never a success, flag or no flag",
    );

    scratch.drop_now().await;
}

#[tokio::test]
async fn a_failure_leaves_the_target_untouched() {
    let Some(scratch) = Scratch::create("rollback").await else {
        return;
    };

    // SQLite permits NULL in a PRIMARY KEY column. PostgreSQL does not, so
    // this migration cannot complete — and must leave nothing behind.
    let (database, _dir) = source(
        "CREATE TABLE keyed (id UUID PRIMARY KEY, label TEXT);
         CREATE TABLE other (id INTEGER PRIMARY KEY, label TEXT);",
    )
    .await;
    database
        .execute(
            "INSERT INTO keyed (id, label) VALUES (NULL, 'no key')",
            Vec::new(),
        )
        .await
        .unwrap();

    let error = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .expect_err("a NULL primary key cannot migrate");
    let message = error.to_string();
    assert!(
        message.contains("keyed"),
        "the error must name the table: {message}"
    );
    assert!(message.contains("NULL"), "and say what is wrong: {message}");

    let client = scratch.client().await;
    for table in ["keyed", "other"] {
        let exists: bool = client
            .query_one(
                &format!("SELECT to_regclass('\"{table}\"') IS NOT NULL"),
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert!(
            !exists,
            "`{table}` survived a failed migration; the rollback did not happen"
        );
    }

    scratch.drop_now().await;
}

#[tokio::test]
async fn a_target_that_already_holds_the_table_is_refused() {
    let Some(scratch) = Scratch::create("occupied").await else {
        return;
    };

    let client = scratch.client().await;
    client
        .batch_execute("CREATE TABLE notes (id BIGINT)")
        .await
        .unwrap();

    let (database, _dir) = source("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);").await;
    let error = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .expect_err("an occupied target must be refused");
    assert!(
        matches!(error, MigrateError::TargetNotEmpty { .. }),
        "{error:?}"
    );

    scratch.drop_now().await;
}

#[tokio::test]
async fn a_dry_run_contacts_nothing_and_still_describes_the_work() {
    // No server needed at all: that is the point of the mode.
    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    seed(&database).await;
    let options = Options {
        dry_run: true,
        ..Default::default()
    };
    let report = forgedb_migrate::migrate(&database, "postgres://nowhere/invalid", &options)
        .await
        .expect("a dry run must not need a reachable target");

    assert!(!report.applied);
    assert_eq!(report.target_version, None);

    // The counts describe work to be done, read from the source. A dry run
    // reporting zero rows for a populated database would be a lie told in the
    // one mode an operator uses to decide whether to go ahead.
    assert_eq!(report.rows_copied(), 9, "{}", report.render());
    assert_eq!(report.foreign_keys_added, 1);
    assert!(report.indexes_created >= 1);
    assert!(
        report.render().contains("to copy"),
        "a plan must not read like a receipt: {}",
        report.render()
    );
    assert!(
        report.schema_sql.contains("CREATE TABLE \"books\""),
        "{}",
        report.schema_sql
    );
    assert!(
        report
            .schema_sql
            .contains("ALTER TABLE \"books\" ADD CONSTRAINT")
    );
    assert!(
        report
            .schema_sql
            .contains("GENERATED BY DEFAULT AS IDENTITY")
    );
}

#[tokio::test]
async fn the_report_never_carries_the_connection_string() {
    let Some(scratch) = Scratch::create("secrets").await else {
        return;
    };

    let (database, _dir) = source("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);").await;
    let report = forgedb_migrate::migrate(&database, &scratch.url, &Options::default())
        .await
        .unwrap();

    let rendered = format!(
        "{}\n{}",
        report.render(),
        serde_json::to_string(&report).unwrap()
    );
    assert!(
        !rendered.contains(&scratch.url),
        "the connection string reached the report",
    );
    for fragment in scratch
        .url
        .split(['/', ':', '@'])
        .filter(|part| part.len() > 6)
    {
        assert!(
            !rendered.contains(fragment),
            "`{fragment}` from the connection string reached the report",
        );
    }

    scratch.drop_now().await;
}

/// Fills the fixture with rows chosen to be awkward.
async fn seed(database: &Database) {
    database
        .execute(
            "INSERT INTO authors (id, name, bio) VALUES
                 ('550e8400-e29b-41d4-a716-446655440000', 'Dan Simmons', NULL),
                 ('6ba7b810-9dad-11d1-80b4-00c04fd430c8', 'Ursula K. Le Guin', 'Wrote things.')",
            Vec::new(),
        )
        .await
        .unwrap();

    database
        .execute(
            "INSERT INTO books
                 (id, author, title, published, added, rating, in_print, metadata, notes, cover, pages)
             VALUES
                 (1, '550e8400-e29b-41d4-a716-446655440000', 'Hyperion',
                  '1989-05-26', '1989-05-26T12:00:00.000000+00:00', ?1, 1,
                  '{\"b\":[1,2],\"a\":\"x\"}', '{\"b\":[1,2],\"a\":\"x\"}', ?2, 482),
                 (2, '6ba7b810-9dad-11d1-80b4-00c04fd430c8', 'The Dispossessed',
                  NULL, NULL, NULL, 0, NULL, NULL, NULL, NULL),
                 (10, '550e8400-e29b-41d4-a716-446655440000', 'Ἀπόλλων — déjà vu 💥',
                  '2000-02-29', '2000-02-29T23:59:59.123456+00:00', ?3, 1,
                  '{}', '[]', ?4, -1)",
            vec![
                forgedb_db::Value::Real(0.1 + 0.2),
                forgedb_db::Value::Blob(vec![0xde, 0xad, 0xbe, 0xef]),
                forgedb_db::Value::Real(f64::MAX),
                forgedb_db::Value::Blob(Vec::new()),
            ],
        )
        .await
        .unwrap();

    database
        .execute(
            "INSERT INTO memberships (team, person, joined) VALUES
                 (1, 1, '2026-01-01T00:00:00.000000+00:00'),
                 (1, 2, NULL)",
            Vec::new(),
        )
        .await
        .unwrap();

    database
        .execute(
            "INSERT INTO \"od\"\"d\" (\"we\"\"ird\") VALUES ('x'), (NULL)",
            Vec::new(),
        )
        .await
        .unwrap();
}

/// The environment variable naming a server reachable by a name its
/// certificate covers.
const TLS_URL_ENV: &str = "FORGEDB_TEST_POSTGRES_TLS_URL";
/// The environment variable naming that server's root certificate.
const TLS_ROOT_ENV: &str = "FORGEDB_TEST_POSTGRES_TLS_ROOT";

/// The TLS connection string and root certificate, or a printed reason.
fn tls_fixture(test: &str) -> Option<(String, std::path::PathBuf)> {
    let (Ok(url), Ok(root)) = (std::env::var(TLS_URL_ENV), std::env::var(TLS_ROOT_ENV)) else {
        eprintln!(
            "SKIPPED {test}: {TLS_URL_ENV} and {TLS_ROOT_ENV} are not both set, so there is \
             no TLS-enabled PostgreSQL to migrate into. Run scripts/postgres-test.sh."
        );
        return None;
    };
    Some((url, std::path::PathBuf::from(root)))
}

#[tokio::test]
async fn a_migration_runs_over_a_verified_tls_connection() {
    let Some((tls_url, root)) = tls_fixture("tls_migration") else {
        return;
    };
    let Some(scratch) = Scratch::create("tls_migration").await else {
        return;
    };

    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    seed(&database).await;

    let url = replace_database(&tls_url, &scratch.name);
    let options = Options {
        tls: forgedb_migrate::TargetTls::PrivateRoot(root),
        ..Options::default()
    };
    let report = forgedb_migrate::migrate(&database, &url, &options)
        .await
        .expect("the migration runs over TLS");

    assert!(report.applied, "{}", report.render());
    assert!(report.succeeded(), "{}", report.render());
    assert!(
        report.transport.contains("verified"),
        "the report must say the connection was verified: {}",
        report.transport
    );
    // Not a smoke test: the rows really crossed the encrypted connection and
    // were compared on the far side.
    assert!(
        report.tables.iter().any(|table| table.rows_copied > 0),
        "{}",
        report.render()
    );

    scratch.drop_now().await;
}

#[tokio::test]
async fn tls_to_an_untrusted_server_fails_rather_than_falling_back() {
    // The failure that matters: a migration that cannot verify the server and
    // carries every row over a cleartext connection anyway.
    let Some((tls_url, _)) = tls_fixture("tls_untrusted") else {
        return;
    };
    let Some(scratch) = Scratch::create("tls_untrusted").await else {
        return;
    };

    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    seed(&database).await;

    // The test server's certificate is self-signed, so the public roots must
    // not accept it.
    let url = replace_database(&tls_url, &scratch.name);
    let options = Options {
        tls: forgedb_migrate::TargetTls::PublicRoots,
        ..Options::default()
    };
    let outcome = forgedb_migrate::migrate(&database, &url, &options).await;

    let error = outcome.expect_err("an unverifiable server must be refused");
    assert!(
        matches!(error, MigrateError::Target(_)),
        "expected a target error, got {error:?}"
    );

    // And the target is untouched: nothing was written over a connection that
    // could not be verified.
    let client = scratch.client().await;
    let tables: i64 = client
        .query_one(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .await
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "a refused connection must leave nothing behind");

    scratch.drop_now().await;
}

#[tokio::test]
async fn a_root_certificate_that_is_not_one_is_refused_before_connecting() {
    let Some((tls_url, _)) = tls_fixture("tls_bad_root") else {
        return;
    };

    let (database, _dir) = source(FIXTURE_SCHEMA).await;
    let dir = tempfile::tempdir().unwrap();
    let junk = dir.path().join("ca.pem");
    std::fs::write(&junk, "not a certificate\n").unwrap();

    let options = Options {
        tls: forgedb_migrate::TargetTls::PrivateRoot(junk),
        ..Options::default()
    };
    let outcome = forgedb_migrate::migrate(&database, &tls_url, &options).await;
    let error = outcome.expect_err("a junk root certificate is refused");
    assert!(
        error.to_string().contains("certificate"),
        "the error should name the problem: {error}"
    );
}
