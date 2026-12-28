//! Schema introspection.
//!
//! SQL parameters cannot bind table or column names, so identifiers that reach
//! generated SQL must be validated against the real schema first. This module
//! is the only sanctioned source of that truth.

use std::collections::BTreeMap;

use rusqlite::Connection;

use crate::error::{DbError, Result};

/// Tables ForgeDB owns. Hidden from the data API so that internal bookkeeping
/// is never readable or writable through it.
pub(crate) const INTERNAL_PREFIX: &str = "_forgedb_";

/// A snapshot of the user-visible schema.
#[derive(Debug, Clone, Default)]
pub struct Schema {
    tables: BTreeMap<String, Table>,
}

impl Schema {
    /// Reads the schema from a connection.
    pub(crate) fn read(connection: &Connection) -> Result<Self> {
        let mut statement = connection
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name",
            )
            .map_err(DbError::from_driver)?;

        let names: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(DbError::from_driver)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from_driver)?;

        let mut tables = BTreeMap::new();
        for name in names {
            if name.starts_with(INTERNAL_PREFIX) {
                continue;
            }
            let columns = read_columns(connection, &name)?;
            tables.insert(name.clone(), Table { name, columns });
        }
        Ok(Self { tables })
    }

    /// Looks up a table by exact name.
    ///
    /// Matching is exact and case-sensitive. SQLite resolves table names
    /// case-insensitively, but accepting that here would mean the name used for
    /// authorization need not be the name used for storage.
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.get(name)
    }

    /// All user-visible table names, sorted.
    pub fn table_names(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }

    /// Number of user-visible tables.
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// Whether the database holds no user-visible tables.
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }
}

/// A user-visible table.
#[derive(Debug, Clone)]
pub struct Table {
    name: String,
    columns: Vec<Column>,
}

impl Table {
    /// The table's name as stored.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The table's columns, in declaration order.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// Looks up a column by exact name.
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// The table name quoted for use in generated SQL.
    ///
    /// Only call this on a `Table` obtained from [`Schema::table`]: the name is
    /// then known to exist, which is what makes interpolation safe. Embedded
    /// quotes are doubled, so a table named `we"ird` cannot break out.
    pub fn quoted_name(&self) -> String {
        quote_identifier(&self.name)
    }
}

/// A column of a user-visible table.
#[derive(Debug, Clone)]
pub struct Column {
    name: String,
    declared_type: String,
    not_null: bool,
    primary_key: bool,
    has_default: bool,
}

impl Column {
    /// The column's name as stored.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared type, verbatim. SQLite does not enforce it.
    pub fn declared_type(&self) -> &str {
        &self.declared_type
    }

    /// Whether the column is declared NOT NULL.
    pub fn not_null(&self) -> bool {
        self.not_null
    }

    /// Whether the column participates in the primary key.
    pub fn primary_key(&self) -> bool {
        self.primary_key
    }

    /// Whether the column has a DEFAULT clause.
    pub fn has_default(&self) -> bool {
        self.has_default
    }

    /// Whether a row may omit this column.
    pub fn is_optional(&self) -> bool {
        !self.not_null || self.has_default || self.primary_key
    }

    /// The column name quoted for use in generated SQL.
    ///
    /// Only call this on a `Column` obtained from [`Table::column`].
    pub fn quoted_name(&self) -> String {
        quote_identifier(&self.name)
    }
}

fn read_columns(connection: &Connection, table: &str) -> Result<Vec<Column>> {
    // `pragma_table_info` is a table-valued function, so the table name binds
    // as a parameter instead of being interpolated.
    let mut statement = connection
        .prepare(
            "SELECT name, type, \"notnull\", dflt_value, pk \
             FROM pragma_table_info(?1) ORDER BY cid",
        )
        .map_err(DbError::from_driver)?;

    let columns = statement
        .query_map([table], |row| {
            Ok(Column {
                name: row.get(0)?,
                declared_type: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                not_null: row.get::<_, i64>(2)? != 0,
                has_default: row.get::<_, Option<String>>(3)?.is_some(),
                primary_key: row.get::<_, i64>(4)? != 0,
            })
        })
        .map_err(DbError::from_driver)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(DbError::from_driver)?;

    Ok(columns)
}

/// Quotes an identifier for generated SQL by doubling embedded quotes.
fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn quoting_doubles_embedded_quotes() {
        assert_eq!(quote_identifier("users"), "\"users\"");
        assert_eq!(quote_identifier("we\"ird"), "\"we\"\"ird\"");
        // The classic break-out attempt becomes an ordinary quoted name.
        assert_eq!(
            quote_identifier("x\"; DROP TABLE users; --"),
            "\"x\"\"; DROP TABLE users; --\""
        );
    }
}
