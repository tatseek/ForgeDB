//! Turning a typed query into parameterised SQL.
//!
//! Every value becomes a `?n` placeholder with a bound [`Value`]. Identifiers
//! are written only after being resolved against the schema, and are quoted with
//! embedded quotes doubled. Those two rules together are what make the generated
//! SQL safe; nothing here concatenates caller text into a statement.

use forgedb_db::{Table, Value};

use crate::ast::{Direction, Filter, IsOperand, Nulls, Operator, Query, Selection};
use crate::error::{QueryError, Result};

/// The escape character declared for `LIKE` patterns.
const LIKE_ESCAPE: char = '\\';

/// A statement and the values to bind to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    /// SQL containing only `?n` placeholders for caller data.
    pub sql: String,
    /// Values to bind, in placeholder order.
    pub params: Vec<Value>,
}

/// Accumulates bound parameters so placeholder numbering stays consistent.
#[derive(Default)]
struct Binder {
    params: Vec<Value>,
}

impl Binder {
    /// Binds a value and returns its placeholder.
    fn bind(&mut self, value: Value) -> String {
        self.params.push(value);
        format!("?{}", self.params.len())
    }
}

/// Builds `SELECT ... FROM table [WHERE ...] [ORDER BY ...] LIMIT ? OFFSET ?`.
pub fn build_select(table: &Table, query: &Query, default_limit: usize) -> Statement {
    let mut binder = Binder::default();
    let mut sql = format!(
        "SELECT {} FROM {}",
        projection(table, &query.selection),
        table.quoted_name()
    );

    append_where(&mut sql, table, &query.filters, &mut binder);
    append_order(&mut sql, table, query);

    // Always bounded: without an explicit limit the default applies, so no
    // request can ask for an unbounded result set.
    let limit = query.limit.unwrap_or(default_limit);
    sql.push_str(&format!(" LIMIT {limit}"));
    if let Some(offset) = query.offset {
        sql.push_str(&format!(" OFFSET {offset}"));
    }

    Statement {
        sql,
        params: binder.params,
    }
}

/// Builds `INSERT INTO table (cols) VALUES (?1, ...) [RETURNING ...]`.
///
/// `columns` must already have been resolved against the schema.
pub fn build_insert(
    table: &Table,
    columns: &[String],
    values: Vec<Value>,
    returning: Option<&Selection>,
) -> Statement {
    let mut binder = Binder::default();
    let placeholders: Vec<String> = values.into_iter().map(|value| binder.bind(value)).collect();
    let names: Vec<String> = columns.iter().map(|name| quote(name)).collect();

    let mut sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        table.quoted_name(),
        names.join(", "),
        placeholders.join(", "),
    );
    append_returning(&mut sql, table, returning);
    Statement {
        sql,
        params: binder.params,
    }
}

/// Builds `UPDATE table SET ... WHERE ...`.
///
/// Refuses an unfiltered update: applying a `PATCH` to every row because a
/// client dropped a parameter is not a recoverable mistake. See ADR-0008.
pub fn build_update(
    table: &Table,
    assignments: &[(String, Value)],
    query: &Query,
    returning: Option<&Selection>,
) -> Result<Statement> {
    if !query.is_filtered() {
        return Err(QueryError::UnfilteredMutation { verb: "UPDATE" });
    }

    let mut binder = Binder::default();
    let sets: Vec<String> = assignments
        .iter()
        .map(|(column, value)| format!("{} = {}", quote(column), binder.bind(value.clone())))
        .collect();

    let mut sql = format!("UPDATE {} SET {}", table.quoted_name(), sets.join(", "));
    append_where(&mut sql, table, &query.filters, &mut binder);
    append_returning(&mut sql, table, returning);

    Ok(Statement {
        sql,
        params: binder.params,
    })
}

/// Builds `DELETE FROM table WHERE ...`.
///
/// Refuses an unfiltered delete, for the same reason as [`build_update`].
pub fn build_delete(
    table: &Table,
    query: &Query,
    returning: Option<&Selection>,
) -> Result<Statement> {
    if !query.is_filtered() {
        return Err(QueryError::UnfilteredMutation { verb: "DELETE" });
    }

    let mut binder = Binder::default();
    let mut sql = format!("DELETE FROM {}", table.quoted_name());
    append_where(&mut sql, table, &query.filters, &mut binder);
    append_returning(&mut sql, table, returning);

    Ok(Statement {
        sql,
        params: binder.params,
    })
}

/// Appends `RETURNING ...` when the caller asked for the affected rows.
fn append_returning(sql: &mut String, table: &Table, returning: Option<&Selection>) {
    if let Some(selection) = returning {
        sql.push_str(" RETURNING ");
        sql.push_str(&projection(table, selection));
    }
}

fn projection(table: &Table, selection: &Selection) -> String {
    match selection {
        Selection::All => {
            // Columns are listed rather than using `*` so the response order is
            // the schema's, not whatever the engine returns.
            table
                .columns()
                .iter()
                .map(|c| c.quoted_name())
                .collect::<Vec<_>>()
                .join(", ")
        }
        Selection::Columns(names) => names
            .iter()
            .map(|name| quote(name))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn append_where(sql: &mut String, _table: &Table, filters: &[Filter], binder: &mut Binder) {
    if filters.is_empty() {
        return;
    }
    let clauses: Vec<String> = filters
        .iter()
        .map(|filter| clause(filter, binder))
        .collect();
    sql.push_str(" WHERE ");
    sql.push_str(&clauses.join(" AND "));
}

fn clause(filter: &Filter, binder: &mut Binder) -> String {
    let column = quote(&filter.column);
    match &filter.operator {
        Operator::Eq(value) => format!("{column} = {}", binder.bind(value.clone())),
        // `<>` does not match NULL in SQL. PostgREST behaves the same way, so a
        // row whose column is NULL is not returned by `neq`.
        Operator::Neq(value) => format!("{column} <> {}", binder.bind(value.clone())),
        Operator::Gt(value) => format!("{column} > {}", binder.bind(value.clone())),
        Operator::Gte(value) => format!("{column} >= {}", binder.bind(value.clone())),
        Operator::Lt(value) => format!("{column} < {}", binder.bind(value.clone())),
        Operator::Lte(value) => format!("{column} <= {}", binder.bind(value.clone())),
        Operator::Like(pattern) => format!(
            "{column} LIKE {} ESCAPE '{LIKE_ESCAPE}'",
            binder.bind(Value::Text(pattern.clone()))
        ),
        // SQLite's LIKE is already case-insensitive for ASCII, but saying so
        // explicitly keeps `like` and `ilike` from being accidentally identical
        // if that default ever changes.
        Operator::ILike(pattern) => format!(
            "UPPER({column}) LIKE UPPER({}) ESCAPE '{LIKE_ESCAPE}'",
            binder.bind(Value::Text(pattern.clone()))
        ),
        Operator::In(values) => {
            let placeholders: Vec<String> = values
                .iter()
                .map(|value| binder.bind(value.clone()))
                .collect();
            format!("{column} IN ({})", placeholders.join(", "))
        }
        Operator::Is(operand) => match operand {
            IsOperand::Null => format!("{column} IS NULL"),
            IsOperand::NotNull => format!("{column} IS NOT NULL"),
            IsOperand::True => format!("{column} = 1"),
            IsOperand::False => format!("{column} = 0"),
        },
    }
}

fn append_order(sql: &mut String, _table: &Table, query: &Query) {
    if query.order.is_empty() {
        return;
    }
    let terms: Vec<String> = query
        .order
        .iter()
        .map(|term| {
            let direction = match term.direction {
                Direction::Asc => "ASC",
                Direction::Desc => "DESC",
            };
            let nulls = match term.nulls {
                Some(Nulls::First) => " NULLS FIRST",
                Some(Nulls::Last) => " NULLS LAST",
                None => "",
            };
            format!("{} {direction}{nulls}", quote(&term.column))
        })
        .collect();
    sql.push_str(" ORDER BY ");
    sql.push_str(&terms.join(", "));
}

/// Quotes an identifier, doubling embedded quotes.
///
/// Only ever called with a name that came from schema introspection.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
