//! Reading policies out of the database.
//!
//! Policies live in ordinary tables, written by ordinary migrations. That keeps
//! them versioned and reviewable alongside the schema they protect, rather than
//! living in a config file that can drift from it.

use std::collections::{BTreeMap, BTreeSet};

use forgedb_db::{Database, DbError, Migration, Value};

use crate::error::{PolicyError, Result};
use crate::policy::{Command, Policy, PolicySet};

/// Table listing the tables with row-level security enabled.
pub const RLS_TABLE: &str = "_forgedb_rls";

/// Table listing the policies themselves.
pub const POLICY_TABLE: &str = "_forgedb_policies";

/// The internal migrations that create the policy tables.
///
/// Applied by the server at startup through
/// [`Database::migrate_internal`](forgedb_db::Database::migrate_internal), so
/// an operator never has to copy boilerplate into their own `migrations/`
/// directory.
pub fn internal_migrations() -> Vec<Migration> {
    vec![Migration {
        version: 1,
        name: "row_level_security".to_owned(),
        sql: format!(
            "CREATE TABLE IF NOT EXISTS {RLS_TABLE} (
    table_name TEXT PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS {POLICY_TABLE} (
    table_name       TEXT NOT NULL,
    name             TEXT NOT NULL,
    command          TEXT NOT NULL,
    using_expression TEXT,
    check_expression TEXT,
    PRIMARY KEY (table_name, name)
);"
        ),
    }]
}

/// SQL that switches row-level security on for `table`.
///
/// Meant to be pasted into a migration. The table name is escaped as a string
/// literal, not spliced as an identifier, so a name containing a quote is
/// stored correctly rather than changing the statement.
pub fn enable_rls_sql(table: &str) -> String {
    format!(
        "INSERT OR IGNORE INTO {RLS_TABLE} (table_name) VALUES ('{}');",
        escape(table)
    )
}

/// SQL that declares one policy.
///
/// `using` restricts which existing rows the caller may see or target;
/// `check` restricts the row a write produces, and falls back to `using`.
pub fn policy_sql(
    table: &str,
    name: &str,
    command: Command,
    using: Option<&str>,
    check: Option<&str>,
) -> String {
    let render = |expression: Option<&str>| match expression {
        Some(text) => format!("'{}'", escape(text)),
        None => "NULL".to_owned(),
    };
    format!(
        "INSERT INTO {POLICY_TABLE} (table_name, name, command, using_expression, check_expression)\n\
         VALUES ('{}', '{}', '{}', {}, {});",
        escape(table),
        escape(name),
        command.as_str(),
        render(using),
        render(check),
    )
}

/// Doubles embedded single quotes, so the result is one SQL string literal.
fn escape(text: &str) -> String {
    text.replace('\'', "''")
}

/// Loads policies from the database.
#[derive(Debug, Clone, Copy)]
pub struct PolicyStore;

impl PolicyStore {
    /// Reads every policy and every RLS-enabled table.
    ///
    /// A policy whose command is not one ForgeDB understands is an error, not a
    /// row to skip: ignoring it would silently drop a restriction.
    pub async fn load(database: &Database) -> Result<PolicySet> {
        let enabled_rows = database
            .query(
                format!("SELECT table_name FROM {RLS_TABLE} ORDER BY table_name"),
                Vec::new(),
            )
            .await?;

        let mut enabled = BTreeSet::new();
        for row in enabled_rows.iter() {
            if let Some(Value::Text(name)) = row.at(0) {
                enabled.insert(name.clone());
            }
        }

        let policy_rows = database
            .query(
                format!(
                    "SELECT table_name, name, command, using_expression, check_expression
                     FROM {POLICY_TABLE} ORDER BY table_name, name"
                ),
                Vec::new(),
            )
            .await?;

        let mut policies = Vec::with_capacity(policy_rows.len());
        for row in policy_rows.iter() {
            let table = text(row.at(0)).unwrap_or_default();
            let name = text(row.at(1)).unwrap_or_default();
            let command_text = text(row.at(2)).unwrap_or_default();
            let Some(command) = Command::parse(&command_text) else {
                return Err(PolicyError::UnknownCommand {
                    policy: name,
                    table,
                    command: command_text,
                });
            };
            policies.push(Policy {
                table,
                name,
                command,
                using: text(row.at(3)),
                check: text(row.at(4)),
            });
        }

        Ok(PolicySet::new(enabled, policies))
    }

    /// The columns of every table, for [`PolicySet::validate`].
    pub async fn table_columns(
        database: &Database,
    ) -> std::result::Result<BTreeMap<String, BTreeSet<String>>, DbError> {
        let schema = database.schema().await?;
        let mut columns = BTreeMap::new();
        for name in schema.table_names() {
            let Some(table) = schema.table(name) else {
                continue;
            };
            columns.insert(
                name.to_owned(),
                table
                    .columns()
                    .iter()
                    .map(|column| column.name().to_owned())
                    .collect(),
            );
        }
        Ok(columns)
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}
