//! Running a migration end to end.
//!
//! The whole thing happens inside one PostgreSQL transaction: schema, data,
//! constraints, indexes *and* verification. PostgreSQL's DDL is transactional,
//! so a migration that fails any check leaves the target exactly as it found
//! it. A half-migrated database is the worst possible outcome — it looks like
//! a database — and this is how it is made unreachable.
//!
//! The order of the waves is explained in [`crate::ddl`]. Briefly: foreign keys
//! are added after the data, which removes any need to order the transfer and
//! makes PostgreSQL's acceptance of each constraint the referential-integrity
//! check.

use forgedb_db::Database;

use crate::error::{MigrateError, Result};
use crate::report::{NoteEntry, Report, TableOutcome, UnsupportedEntry, VerificationSummary};
use crate::target::Target;
use crate::{ddl, introspect, transfer, verify};

/// How a migration should behave.
#[derive(Debug, Clone)]
pub struct Options {
    /// Proceed even though objects will be left behind.
    ///
    /// Off by default. The alternative — migrating what fits and mentioning
    /// the rest at the end — produces a target that looks complete and is not.
    pub allow_unsupported: bool,
    /// Create the schema but transfer no rows.
    pub schema_only: bool,
    /// Compare both databases row by row before committing.
    ///
    /// On by default, and turning it off is the only way to get an unverified
    /// migration. The flag exists for a second pass over a dataset already
    /// verified once, not for ordinary use.
    pub verify: bool,
    /// Introspect and render the DDL without contacting a target.
    pub dry_run: bool,
    /// How to reach the target: cleartext, or TLS with verification.
    pub tls: crate::tls::TargetTls,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            allow_unsupported: false,
            schema_only: false,
            verify: true,
            dry_run: false,
            tls: crate::tls::TargetTls::Disabled,
        }
    }
}

/// Migrates `source` into the PostgreSQL database at `url`.
///
/// `url` is a connection string carrying a password. It is passed straight to
/// the driver and never logged, never stored in the report, and never included
/// in an error.
pub async fn migrate(source: &Database, url: &str, options: &Options) -> Result<Report> {
    let model = introspect::read(source).await?;

    let unsupported: Vec<UnsupportedEntry> = model
        .unsupported
        .iter()
        .map(UnsupportedEntry::from)
        .collect();
    let notes: Vec<NoteEntry> = model.notes.iter().map(NoteEntry::from).collect();
    let schema_sql = ddl::script(&model);

    if !model.unsupported.is_empty() && !options.allow_unsupported {
        tracing::error!(
            count = model.unsupported.len(),
            "refusing to migrate: the source holds objects that cannot be carried across"
        );
        return Err(MigrateError::Unsupported {
            count: model.unsupported.len(),
        });
    }

    if options.dry_run {
        // Counted on the source, which a dry run is free to read: a report
        // that said "0 row(s)" for a table holding thousands would be worse
        // than no number at all.
        let mut tables = Vec::with_capacity(model.tables.len());
        for table in &model.tables {
            tables.push(TableOutcome {
                table: table.name.clone(),
                rows_copied: if options.schema_only {
                    0
                } else {
                    count_source(source, table).await?
                },
                verification: None,
            });
        }

        return Ok(Report {
            applied: false,
            target_version: None,
            transport: "not contacted (dry run)".to_owned(),
            tables,
            unsupported,
            notes,
            excluded: model.excluded,
            foreign_keys_added: model.tables.iter().map(|t| t.foreign_keys.len()).sum(),
            indexes_created: model.tables.iter().map(|t| t.indexes.len()).sum(),
            schema_sql,
        });
    }

    let target = Target::connect_with(url, &options.tls).await?;
    tracing::info!(
        version = target.version(),
        "connected to the target database"
    );

    for table in &model.tables {
        if target.has_table(&table.name).await? {
            return Err(MigrateError::TargetNotEmpty {
                name: table.name.clone(),
            });
        }
    }

    // Everything from here to COMMIT is one transaction. A failure anywhere
    // rolls the target back to empty.
    target.batch("BEGIN").await?;

    match apply(source, &target, &model, options).await {
        Ok(applied) => {
            target.batch("COMMIT").await?;
            tracing::info!(
                tables = applied.outcomes.len(),
                rows = applied
                    .outcomes
                    .iter()
                    .map(|table| table.rows_copied)
                    .sum::<u64>(),
                "migration committed"
            );
            Ok(Report {
                applied: true,
                target_version: Some(target.version().to_owned()),
                transport: options.tls.describe().to_owned(),
                tables: applied.outcomes,
                unsupported,
                notes,
                excluded: model.excluded,
                foreign_keys_added: applied.foreign_keys,
                indexes_created: applied.indexes,
                schema_sql,
            })
        }
        Err(error) => {
            // Reported rather than swallowed: if the rollback itself fails the
            // operator needs to know that too.
            if let Err(rollback) = target.batch("ROLLBACK").await {
                tracing::error!(%rollback, "the target could not be rolled back");
            } else {
                tracing::info!("migration rolled back; the target is unchanged");
            }
            Err(error)
        }
    }
}

/// Catches, with a useful message, what the target would reject obscurely.
///
/// SQLite permits NULL in a `PRIMARY KEY` column — a documented quirk kept for
/// backwards compatibility — and PostgreSQL does not. Left alone, such a row
/// fails somewhere inside a batch insert with a driver error naming a
/// constraint and no row. Finding it first costs one indexed count per key
/// column and turns that into a sentence.
async fn preflight(source: &Database, table: &crate::model::Table) -> Result<()> {
    for column in &table.primary_key {
        let sql = format!(
            "SELECT count(*) FROM {} WHERE {} IS NULL",
            ddl::quote(&table.name),
            ddl::quote(column),
        );
        let rows = source.query(sql, Vec::new()).await?;
        let nulls = rows
            .first()
            .and_then(|row| row.at(0))
            .and_then(forgedb_db::Value::as_integer)
            .unwrap_or(0);

        if nulls > 0 {
            return Err(MigrateError::Verification {
                table: table.name.clone(),
                detail: format!(
                    "the primary-key column `{column}` holds {nulls} NULL(s). SQLite \
                     allows that; PostgreSQL does not. Give those rows a key, or \
                     drop them, before migrating."
                ),
            });
        }
    }
    Ok(())
}

/// Counts the rows one source table holds.
async fn count_source(source: &Database, table: &crate::model::Table) -> Result<u64> {
    let sql = format!("SELECT count(*) FROM {}", ddl::quote(&table.name));
    let rows = source.query(sql, Vec::new()).await?;
    let count = rows
        .first()
        .and_then(|row| row.at(0))
        .and_then(forgedb_db::Value::as_integer)
        .unwrap_or(0);
    Ok(count.max(0).unsigned_abs())
}

/// What one run managed to apply.
struct Applied {
    outcomes: Vec<TableOutcome>,
    foreign_keys: usize,
    indexes: usize,
}

async fn apply(
    source: &Database,
    target: &Target,
    model: &crate::model::SchemaModel,
    options: &Options,
) -> Result<Applied> {
    for table in &model.tables {
        preflight(source, table).await?;
        target.batch(&ddl::create_table(table)).await?;
    }
    tracing::info!(tables = model.tables.len(), "tables created");

    let mut outcomes = Vec::with_capacity(model.tables.len());
    for table in &model.tables {
        let rows_copied = if options.schema_only {
            0
        } else {
            let copied = transfer::copy_table(source, target, table).await?;
            tracing::info!(table = %table.name, rows = copied, "table transferred");
            copied
        };
        outcomes.push(TableOutcome {
            table: table.name.clone(),
            rows_copied,
            verification: None,
        });
    }

    // Each constraint validates every row already present, so this is the
    // referential-integrity check as well as the schema step.
    let mut foreign_keys = 0;
    for table in &model.tables {
        for statement in ddl::add_foreign_keys(table) {
            target.batch(&statement).await?;
            foreign_keys += 1;
        }
    }
    if foreign_keys > 0 {
        tracing::info!(foreign_keys, "foreign keys added and validated");
    }

    let mut indexes = 0;
    for table in &model.tables {
        for statement in ddl::create_indexes(table) {
            target.batch(&statement).await?;
            indexes += 1;
        }
        if let Some(statement) = ddl::advance_identity(table) {
            target.execute(&statement).await?;
        }
    }

    if options.verify && !options.schema_only {
        for (outcome, table) in outcomes.iter_mut().zip(&model.tables) {
            let verification = verify::verify_table(source, target, table).await?;
            if let Some(failure) = verification.failure() {
                tracing::error!(table = %table.name, %failure, "verification failed");
                return Err(MigrateError::Verification {
                    table: table.name.clone(),
                    detail: failure,
                });
            }
            tracing::info!(table = %table.name, "verified");
            outcome.verification = Some(VerificationSummary::from(&verification));
        }
    }

    Ok(Applied {
        outcomes,
        foreign_keys,
        indexes,
    })
}
