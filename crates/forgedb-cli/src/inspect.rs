//! The `forgedb inspect` command.
//!
//! Prints the schema as ForgeDB sees it — which is not quite the same as what
//! the SQL said. The data API works from this view: a column's *declared* type
//! decides which filter operands are accepted, and a table absent from this
//! view cannot be reached over HTTP at all. Showing the operator the same view
//! turns "why does `?score=gt.abc` fail" into a one-command answer.

use clap::Args;
use forgedb_core::config::Config;
use forgedb_db::{Database, Schema};
use serde_json::json;

/// Flags accepted by `forgedb inspect`.
#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Inspect only this table.
    table: Option<String>,

    /// Print the schema as JSON.
    #[arg(long)]
    json: bool,

    /// Count the rows in each table.
    ///
    /// A full scan per table. Off by default so `inspect` stays instant on a
    /// large database.
    #[arg(long)]
    counts: bool,
}

/// Reads the schema and prints it.
pub async fn run(config: Config, args: InspectArgs) -> Result<(), Box<dyn std::error::Error>> {
    if !config.database.path.exists() {
        return Err(format!(
            "no database at {}; run `forgedb start` to create it",
            config.database.path.display()
        )
        .into());
    }

    let db = Database::open(&config.database).await?;
    let schema = db.schema().await?;
    let protected = protected_tables(&db).await;

    if let Some(wanted) = &args.table
        && schema.table(wanted).is_none()
    {
        let known: Vec<&str> = schema.table_names().collect();
        db.close().await;
        return Err(format!(
            "no table `{wanted}` in the data API's view of the schema. Known: {}",
            if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            }
        )
        .into());
    }

    let wanted: Vec<&forgedb_db::Table> = schema
        .table_names()
        .filter(|name| args.table.as_deref().is_none_or(|only| *name == only))
        .filter_map(|name| schema.table(name))
        .collect();

    let mut counts = Vec::with_capacity(wanted.len());
    for table in &wanted {
        counts.push(if args.counts {
            count_rows(&db, table).await
        } else {
            None
        });
    }
    db.close().await;

    if args.json {
        print_json(&wanted, &counts, &protected)?;
    } else {
        print_text(&schema, &wanted, &counts, &protected);
    }
    Ok(())
}

fn print_json(
    tables: &[&forgedb_db::Table],
    counts: &[Option<i64>],
    protected: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let rendered: Vec<_> = tables
        .iter()
        .zip(counts)
        .map(|(table, count)| {
            json!({
                "name": table.name(),
                "row_level_security": protected.iter().any(|name| name == table.name()),
                "rows": count,
                "columns": table.columns().iter().map(|column| json!({
                    "name": column.name(),
                    "declared_type": column.declared_type(),
                    "not_null": column.not_null(),
                    "primary_key": column.primary_key(),
                    "has_default": column.has_default(),
                    "optional_on_insert": column.is_optional(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"tables": rendered}))?
    );
    Ok(())
}

fn print_text(
    schema: &Schema,
    tables: &[&forgedb_db::Table],
    counts: &[Option<i64>],
    protected: &[String],
) {
    if schema.is_empty() {
        println!("The schema is empty. Write a migration and run `forgedb start`.");
        return;
    }

    for (table, count) in tables.iter().zip(counts) {
        let guarded = protected.iter().any(|name| name == table.name());
        print!("{}", table.name());
        if let Some(rows) = count {
            print!("  ({rows} row(s))");
        }
        println!(
            "{}",
            if guarded {
                "  [row-level security ON]"
            } else {
                "  [unrestricted]"
            }
        );

        let width = table
            .columns()
            .iter()
            .map(|column| column.name().len())
            .max()
            .unwrap_or(4)
            .max(4);

        for column in table.columns() {
            let mut flags = Vec::new();
            if column.primary_key() {
                flags.push("primary key");
            }
            if column.not_null() {
                flags.push("not null");
            }
            if column.has_default() {
                flags.push("default");
            }
            if column.is_optional() {
                flags.push("optional on insert");
            }
            println!(
                "    {:<width$}  {:<16}  {}",
                column.name(),
                column.declared_type(),
                flags.join(", "),
            );
        }
        println!();
    }

    let unguarded: Vec<&str> = tables
        .iter()
        .map(|table| table.name())
        .filter(|name| !protected.iter().any(|guarded| guarded == name))
        .collect();
    if !unguarded.is_empty() {
        println!(
            "Note: {} table(s) have no row-level security, so any caller can read and\n\
             write them: {}. See docs/RLS_DESIGN.md.",
            unguarded.len(),
            unguarded.join(", "),
        );
    }
}

/// Tables with row-level security enabled.
async fn protected_tables(db: &Database) -> Vec<String> {
    let Ok(rows) = db
        .query("SELECT table_name FROM _forgedb_rls", Vec::new())
        .await
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            row.at(0)
                .and_then(forgedb_db::Value::as_text)
                .map(str::to_owned)
        })
        .collect()
}

/// Counts one table's rows.
///
/// The name comes from the schema ForgeDB itself read, and is quoted by the
/// same code the data API uses, so this cannot be turned into injection by a
/// hostile table name.
async fn count_rows(db: &Database, table: &forgedb_db::Table) -> Option<i64> {
    let sql = format!("SELECT count(*) FROM {}", table.quoted_name());
    let rows = db.query(sql, Vec::new()).await.ok()?;
    rows.first()?.at(0)?.as_integer()
}
