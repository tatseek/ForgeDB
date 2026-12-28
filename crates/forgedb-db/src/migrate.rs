//! Schema migration tracking.
//!
//! Migrations are forward-only SQL files named `NNNN_description.sql`. Each is
//! applied inside a transaction and recorded with a checksum of its text; an
//! already-applied migration whose text has changed is an error, not a warning.

use std::path::Path;

use rusqlite::Connection;
use sha2::{Digest as _, Sha256};

use crate::database::Database;
use crate::error::{DbError, Result};

/// The ledger recording migrations the operator wrote.
const USER_LEDGER: &str = "_forgedb_migrations";

/// The ledger recording migrations ForgeDB applies for its own tables.
///
/// Kept separate so that auth and policy tables can be created at startup
/// without appearing in the operator's `migrations/` directory, and without
/// their version numbers colliding with the operator's.
const INTERNAL_LEDGER: &str = "_forgedb_internal_migrations";

/// DDL for one ledger.
///
/// `ledger` is one of the two constants above, never a caller-supplied name:
/// an identifier cannot be bound as a parameter, so the only safe source for
/// one is a literal.
fn ledger_ddl(ledger: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {ledger} (
    version    INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    checksum   TEXT    NOT NULL,
    applied_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
)"
    )
}

/// A migration awaiting application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// Ordering key, parsed from the file name prefix. Must be unique.
    pub version: i64,
    /// Human-readable name, parsed from the rest of the file name.
    pub name: String,
    /// The SQL to execute.
    pub sql: String,
}

impl Migration {
    /// Hex-encoded SHA-256 of the migration text.
    pub fn checksum(&self) -> String {
        let digest = Sha256::digest(self.sql.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Parses `NNNN_description.sql` into a migration.
    fn from_file(path: &Path) -> Result<Self> {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| DbError::Migration {
                name: path.display().to_string(),
                reason: "file name is not valid UTF-8".to_owned(),
            })?
            .to_owned();

        let stem = file_name
            .strip_suffix(".sql")
            .ok_or_else(|| DbError::Migration {
                name: file_name.clone(),
                reason: "expected a .sql extension".to_owned(),
            })?;

        let (version_text, name) = stem.split_once('_').ok_or_else(|| DbError::Migration {
            name: file_name.clone(),
            reason: "expected a name of the form NNNN_description.sql".to_owned(),
        })?;

        let version: i64 = version_text.parse().map_err(|_| DbError::Migration {
            name: file_name.clone(),
            reason: format!("`{version_text}` is not a version number"),
        })?;

        let sql = std::fs::read_to_string(path).map_err(|source| DbError::Migration {
            name: file_name.clone(),
            reason: format!("could not be read: {source}"),
        })?;

        Ok(Self {
            version,
            name: name.to_owned(),
            sql,
        })
    }
}

/// A migration recorded as applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    /// Ordering key.
    pub version: i64,
    /// Name recorded at the time it was applied.
    pub name: String,
    /// When it was applied, as an ISO-8601 UTC timestamp.
    pub applied_at: String,
}

/// The outcome of a migration run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MigrationReport {
    /// Migrations applied by this run, in order.
    pub applied: Vec<AppliedMigration>,
    /// Migrations already recorded before this run.
    pub already_applied: usize,
}

impl MigrationReport {
    /// Whether this run changed the schema.
    pub fn changed(&self) -> bool {
        !self.applied.is_empty()
    }
}

impl Database {
    /// Loads migrations from `directory` and applies any not yet recorded.
    ///
    /// A missing directory is not an error: a project need not have migrations.
    pub async fn migrate_from_dir(&self, directory: &Path) -> Result<MigrationReport> {
        let migrations = load_directory(directory)?;
        self.migrate(migrations).await
    }

    /// Applies `migrations`, skipping any already recorded.
    ///
    /// Each migration runs in its own transaction, so a failure leaves earlier
    /// migrations applied and the failing one fully rolled back.
    pub async fn migrate(&self, migrations: Vec<Migration>) -> Result<MigrationReport> {
        self.with_writer(move |connection| apply_all(connection, migrations, USER_LEDGER))
            .await
    }

    /// Applies ForgeDB's own migrations, recorded in a separate ledger.
    ///
    /// Used at startup for the tables auth and row-level security need. They
    /// are versioned exactly as user migrations are, including drift
    /// detection, so an upgrade that changes one is caught rather than
    /// silently re-run.
    pub async fn migrate_internal(&self, migrations: Vec<Migration>) -> Result<MigrationReport> {
        self.with_writer(move |connection| apply_all(connection, migrations, INTERNAL_LEDGER))
            .await
    }

    /// Lists migrations recorded as applied, oldest first.
    pub async fn applied_migrations(&self) -> Result<Vec<AppliedMigration>> {
        self.with_reader(|connection| {
            connection
                .execute_batch(&ledger_ddl(USER_LEDGER))
                .map_err(DbError::from_driver)?;
            let mut statement = connection
                .prepare(
                    "SELECT version, name, applied_at FROM _forgedb_migrations ORDER BY version",
                )
                .map_err(DbError::from_driver)?;
            let applied = statement
                .query_map([], |row| {
                    Ok(AppliedMigration {
                        version: row.get(0)?,
                        name: row.get(1)?,
                        applied_at: row.get(2)?,
                    })
                })
                .map_err(DbError::from_driver)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(DbError::from_driver)?;
            Ok(applied)
        })
        .await
    }
}

/// Reads and sorts `NNNN_*.sql` files from a directory.
fn load_directory(directory: &Path) -> Result<Vec<Migration>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }

    let entries = std::fs::read_dir(directory).map_err(|source| DbError::Migration {
        name: directory.display().to_string(),
        reason: format!("could not be listed: {source}"),
    })?;

    let mut migrations = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| DbError::Migration {
            name: directory.display().to_string(),
            reason: format!("could not be listed: {source}"),
        })?;
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "sql") {
            migrations.push(Migration::from_file(&path)?);
        }
    }

    migrations.sort_by_key(|migration| migration.version);

    // Duplicate versions would make application order ambiguous.
    if let Some(duplicate) = migrations
        .windows(2)
        .find(|pair| pair[0].version == pair[1].version)
    {
        return Err(DbError::Migration {
            name: duplicate[1].name.clone(),
            reason: format!(
                "version {} is used by more than one migration",
                duplicate[1].version
            ),
        });
    }

    Ok(migrations)
}

/// Renders an error together with its causes, for an operator-facing message.
fn describe(error: &DbError) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

fn apply_all(
    connection: &mut Connection,
    migrations: Vec<Migration>,
    ledger: &str,
) -> Result<MigrationReport> {
    connection
        .execute_batch(&ledger_ddl(ledger))
        .map_err(DbError::from_driver)?;

    let mut report = MigrationReport::default();
    for migration in migrations {
        let recorded: Option<(String, String)> = connection
            .query_row(
                &format!("SELECT name, checksum FROM {ledger} WHERE version = ?1"),
                [migration.version],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(DbError::from_driver(other)),
            })?;

        if let Some((recorded_name, recorded_checksum)) = recorded {
            if recorded_checksum != migration.checksum() {
                return Err(DbError::MigrationDrift {
                    version: migration.version,
                    name: recorded_name,
                });
            }
            report.already_applied += 1;
            continue;
        }

        let transaction = connection.transaction().map_err(DbError::from_driver)?;
        transaction.execute_batch(&migration.sql).map_err(|error| {
            // Migration SQL is written by the operator, not by a client, so the
            // driver's description of what went wrong is exactly what they need
            // and is safe to surface here. It reaches a terminal, never an HTTP
            // response: `ApiError::from(DbError)` maps `Migration` nowhere.
            DbError::Migration {
                name: format!("{:04}_{}", migration.version, migration.name),
                reason: describe(&DbError::from_driver(error)),
            }
        })?;
        transaction
            .execute(
                &format!("INSERT INTO {ledger} (version, name, checksum) VALUES (?1, ?2, ?3)"),
                rusqlite::params![migration.version, migration.name, migration.checksum()],
            )
            .map_err(DbError::from_driver)?;

        let applied_at: String = transaction
            .query_row(
                &format!("SELECT applied_at FROM {ledger} WHERE version = ?1"),
                [migration.version],
                |row| row.get(0),
            )
            .map_err(DbError::from_driver)?;

        transaction.commit().map_err(DbError::from_driver)?;

        tracing::info!(
            version = migration.version,
            name = %migration.name,
            "applied migration",
        );
        report.applied.push(AppliedMigration {
            version: migration.version,
            name: migration.name,
            applied_at,
        });
    }

    Ok(report)
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_stable_and_content_sensitive() {
        let one = Migration {
            version: 1,
            name: "a".into(),
            sql: "SELECT 1".into(),
        };
        let same = Migration {
            version: 9,
            name: "z".into(),
            sql: "SELECT 1".into(),
        };
        let different = Migration {
            version: 1,
            name: "a".into(),
            sql: "SELECT 2".into(),
        };

        assert_eq!(one.checksum(), same.checksum(), "checksum covers sql only");
        assert_ne!(one.checksum(), different.checksum());
        assert_eq!(
            one.checksum().len(),
            64,
            "sha-256 renders as 64 hex characters"
        );
    }

    #[test]
    fn missing_directory_yields_no_migrations() {
        let migrations = load_directory(Path::new("no-such-directory-here")).unwrap();
        assert!(migrations.is_empty());
    }
}
