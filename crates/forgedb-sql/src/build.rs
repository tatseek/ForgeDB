//! Turning a typed query into parameterised SQL.
//!
//! Every value becomes a `?n` placeholder with a bound [`Value`]. Identifiers
//! are written only after being resolved against the schema, and are quoted with
//! embedded quotes doubled. Those two rules together are what make the generated
//! SQL safe; nothing here concatenates caller text into a statement.
//!
//! Every function here also takes an [`Access`] decision. That is deliberate: a
//! route that has not decided what the caller may touch cannot produce a
//! statement at all, so row-level security cannot be forgotten by adding a new
//! handler.

use forgedb_db::{Table, Value};

use crate::access::{Access, Predicate};
use crate::ast::{Condition, Direction, Filter, IsOperand, Nulls, Operator, Query, Selection};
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

/// Turns an access decision into a predicate, or refuses outright.
///
/// A denied decision, and a policy that simplifies to [`Predicate::Never`],
/// both stop here: no statement is produced for a request that cannot match a
/// single row.
fn policy_predicate(access: &Access) -> Result<Option<Predicate>> {
    match access {
        Access::Unrestricted => Ok(None),
        Access::Denied => Err(QueryError::AccessDenied),
        Access::Restricted(predicate) => match predicate.clone().simplify() {
            Predicate::Never => Err(QueryError::AccessDenied),
            Predicate::Always => Ok(None),
            narrowed => Ok(Some(narrowed)),
        },
    }
}

/// Builds `SELECT ... FROM table [WHERE ...] [ORDER BY ...] LIMIT ? OFFSET ?`.
pub fn build_select(
    table: &Table,
    query: &Query,
    default_limit: usize,
    access: &Access,
) -> Result<Statement> {
    let policy = policy_predicate(access)?;
    let mut binder = Binder::default();
    let mut sql = format!(
        "SELECT {} FROM {}",
        projection(table, &query.selection),
        table.quoted_name()
    );

    append_where(
        &mut sql,
        query.condition.as_ref(),
        policy.as_ref(),
        &mut binder,
    );
    append_order(&mut sql, query);

    // Always bounded: without an explicit limit the default applies, so no
    // request can ask for an unbounded result set.
    let limit = query.limit.unwrap_or(default_limit);
    sql.push_str(&format!(" LIMIT {limit}"));
    if let Some(offset) = query.offset {
        sql.push_str(&format!(" OFFSET {offset}"));
    }

    Ok(Statement {
        sql,
        params: binder.params,
    })
}

/// Builds `INSERT INTO table (cols) VALUES (?1, ...) [RETURNING ...]`.
///
/// `columns` must already have been resolved against the schema.
///
/// An insert has no existing rows to filter, so a restricting policy applies to
/// the *resulting* row as a `WITH CHECK`. That check cannot happen here — the
/// row does not exist until the statement runs — so the caller runs the insert
/// inside a transaction and tests the returned row against the same `Access`.
pub fn build_insert(
    table: &Table,
    columns: &[String],
    values: Vec<Value>,
    returning: Option<&Selection>,
    access: &Access,
) -> Result<Statement> {
    if matches!(access, Access::Denied) {
        return Err(QueryError::AccessDenied);
    }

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
    Ok(Statement {
        sql,
        params: binder.params,
    })
}

/// Builds `UPDATE table SET ... WHERE ...`.
///
/// Refuses an unfiltered update: applying a `PATCH` to every row because a
/// client dropped a parameter is not a recoverable mistake. See ADR-0009.
pub fn build_update(
    table: &Table,
    assignments: &[(String, Value)],
    query: &Query,
    returning: Option<&Selection>,
    access: &Access,
) -> Result<Statement> {
    if !query.is_filtered() {
        return Err(QueryError::UnfilteredMutation { verb: "UPDATE" });
    }
    let policy = policy_predicate(access)?;

    let mut binder = Binder::default();
    let sets: Vec<String> = assignments
        .iter()
        .map(|(column, value)| format!("{} = {}", quote(column), binder.bind(value.clone())))
        .collect();

    let mut sql = format!("UPDATE {} SET {}", table.quoted_name(), sets.join(", "));
    append_where(
        &mut sql,
        query.condition.as_ref(),
        policy.as_ref(),
        &mut binder,
    );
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
    access: &Access,
) -> Result<Statement> {
    if !query.is_filtered() {
        return Err(QueryError::UnfilteredMutation { verb: "DELETE" });
    }
    let policy = policy_predicate(access)?;

    let mut binder = Binder::default();
    let mut sql = format!("DELETE FROM {}", table.quoted_name());
    append_where(
        &mut sql,
        query.condition.as_ref(),
        policy.as_ref(),
        &mut binder,
    );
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

/// Appends the WHERE clause: the caller's condition and the policy predicate,
/// combined with AND.
///
/// Both sides are parenthesised when compound. That is not cosmetic. `AND`
/// binds tighter than `OR`, so an unparenthesised caller condition `a OR b`
/// joined to a policy would read as `a OR (b AND policy)`, and every row
/// matching `a` would escape the policy entirely. The parentheses are the only
/// thing standing between `or=` and a silent row-level-security bypass; see
/// ADR-0029.
fn append_where(
    sql: &mut String,
    condition: Option<&Condition>,
    policy: Option<&Predicate>,
    binder: &mut Binder,
) {
    let mut clauses: Vec<String> = Vec::new();
    if let Some(condition) = condition {
        clauses.push(render_condition(condition, binder));
    }
    if let Some(predicate) = policy {
        clauses.push(render(predicate, binder));
    }
    if clauses.is_empty() {
        return;
    }
    sql.push_str(" WHERE ");
    sql.push_str(&clauses.join(" AND "));
}

/// Renders the caller's condition, parenthesising every compound form.
///
/// A bare [`Condition::Filter`] needs no parentheses — it carries no operator
/// that `AND` could bind away from — but every form that joins or negates
/// does. See [`append_where`] for why that matters.
fn render_condition(condition: &Condition, binder: &mut Binder) -> String {
    match condition {
        Condition::Filter(filter) => clause(filter, binder),
        Condition::All(parts) => {
            let rendered: Vec<String> = parts
                .iter()
                .map(|part| render_condition(part, binder))
                .collect();
            format!("({})", rendered.join(" AND "))
        }
        Condition::Any(parts) => {
            let rendered: Vec<String> = parts
                .iter()
                .map(|part| render_condition(part, binder))
                .collect();
            format!("({})", rendered.join(" OR "))
        }
        // SQL's three-valued logic is left alone: `NOT (col = ?)` is NULL, not
        // true, when the column is NULL, so such a row is excluded by `eq` and
        // by `not.eq` alike. PostgREST behaves the same way.
        Condition::Not(inner) => format!("NOT ({})", render_condition(inner, binder)),
    }
}

/// Renders a policy predicate, parenthesising compound forms.
fn render(predicate: &Predicate, binder: &mut Binder) -> String {
    match predicate {
        Predicate::Always => "1 = 1".to_owned(),
        Predicate::Never => "1 = 0".to_owned(),
        Predicate::Filter(filter) => clause(filter, binder),
        Predicate::All(parts) => {
            let rendered: Vec<String> = parts.iter().map(|part| render(part, binder)).collect();
            format!("({})", rendered.join(" AND "))
        }
        Predicate::Any(parts) => {
            let rendered: Vec<String> = parts.iter().map(|part| render(part, binder)).collect();
            format!("({})", rendered.join(" OR "))
        }
    }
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
        // `case_sensitive_like` is on, so UPPER on both sides is what makes
        // `ilike` case-insensitive.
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

fn append_order(sql: &mut String, query: &Query) {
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
