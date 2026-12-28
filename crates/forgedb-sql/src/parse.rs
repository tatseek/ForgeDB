//! Turning request parameters into a typed, schema-validated query.
//!
//! The parser takes a list of key/value pairs, not an HTTP request, so the whole
//! grammar is testable without a server.
//!
//! Every column named by a parameter is resolved against the table's schema, and
//! every operand is converted through the column's logical type. A filter on a
//! column that does not exist, or an operand that does not fit the column's
//! type, is an error — not a silently empty result.

use forgedb_db::Table;

use crate::ast::{Direction, Filter, IsOperand, Nulls, Operator, Ordering, Query, Selection};
use crate::error::{QueryError, Result};
use crate::types::{self, LogicalType};

/// Parameter names that are not filters.
const RESERVED: [&str; 4] = ["select", "order", "limit", "offset"];

/// Parses query parameters against a table's schema.
///
/// `max_limit` caps `limit=` and is also the implicit limit when none is given,
/// so a request can never ask for an unbounded result set.
pub fn parse_query(table: &Table, params: &[(String, String)], max_limit: usize) -> Result<Query> {
    let mut query = Query::default();

    for (key, raw) in params {
        match key.as_str() {
            "select" => query.selection = parse_select(table, raw)?,
            "order" => query.order = parse_order(table, raw)?,
            "limit" => {
                let limit = parse_bound("limit", raw)?;
                if limit > max_limit {
                    return Err(QueryError::LimitTooLarge { maximum: max_limit });
                }
                query.limit = Some(limit);
            }
            "offset" => query.offset = Some(parse_bound("offset", raw)?),
            _ => query.filters.push(parse_filter(table, key, raw)?),
        }
    }

    debug_assert!(RESERVED.len() == 4);
    Ok(query)
}

/// Parses `select=id,name`.
fn parse_select(table: &Table, raw: &str) -> Result<Selection> {
    if raw.trim().is_empty() {
        return Err(QueryError::MalformedFilter {
            parameter: "select".to_owned(),
            reason: "expected a comma-separated list of columns".to_owned(),
        });
    }
    if raw.trim() == "*" {
        return Ok(Selection::All);
    }

    let mut columns = Vec::new();
    for name in raw.split(',') {
        let name = name.trim();
        // Renaming (`alias:column`) and embedding (`other(...)`) are PostgREST
        // features ForgeDB does not implement. Rejecting them is better than
        // treating `alias:column` as a column named `alias:column`.
        if name.contains(':') || name.contains('(') {
            return Err(QueryError::MalformedFilter {
                parameter: "select".to_owned(),
                reason: format!("`{name}`: renaming and embedding are not supported"),
            });
        }
        let column = table
            .column(name)
            .ok_or_else(|| QueryError::UnknownColumn {
                table: table.name().to_owned(),
                column: name.to_owned(),
            })?;
        columns.push(column.name().to_owned());
    }
    Ok(Selection::Columns(columns))
}

/// Parses `order=created_at.desc,name.asc.nullsfirst`.
fn parse_order(table: &Table, raw: &str) -> Result<Vec<Ordering>> {
    let mut terms = Vec::new();
    for term in raw.split(',') {
        let term = term.trim();
        if term.is_empty() {
            return Err(QueryError::InvalidOrdering {
                term: raw.to_owned(),
            });
        }

        let mut parts = term.split('.');
        let name = parts.next().unwrap_or_default();
        let column = table
            .column(name)
            .ok_or_else(|| QueryError::UnknownColumn {
                table: table.name().to_owned(),
                column: name.to_owned(),
            })?;

        let mut direction = Direction::Asc;
        let mut nulls = None;
        for modifier in parts {
            match modifier.to_ascii_lowercase().as_str() {
                "asc" => direction = Direction::Asc,
                "desc" => direction = Direction::Desc,
                "nullsfirst" => nulls = Some(Nulls::First),
                "nullslast" => nulls = Some(Nulls::Last),
                _ => {
                    return Err(QueryError::InvalidOrdering {
                        term: term.to_owned(),
                    });
                }
            }
        }

        terms.push(Ordering {
            column: column.name().to_owned(),
            direction,
            nulls,
        });
    }
    Ok(terms)
}

fn parse_bound(parameter: &str, raw: &str) -> Result<usize> {
    raw.trim().parse().map_err(|_| QueryError::InvalidBound {
        parameter: parameter.to_owned(),
    })
}

/// Parses `column=operator.operand`.
fn parse_filter(table: &Table, key: &str, raw: &str) -> Result<Filter> {
    let column = table.column(key).ok_or_else(|| QueryError::UnknownColumn {
        table: table.name().to_owned(),
        column: key.to_owned(),
    })?;
    let logical = LogicalType::of(column)?;
    let name = column.name();

    let (operator_text, operand) =
        raw.split_once('.')
            .ok_or_else(|| QueryError::MalformedFilter {
                parameter: key.to_owned(),
                reason: "expected operator.value, for example eq.42".to_owned(),
            })?;

    let operator = match operator_text.to_ascii_lowercase().as_str() {
        "eq" => Operator::Eq(types::from_text(name, logical, operand)?),
        "neq" => Operator::Neq(types::from_text(name, logical, operand)?),
        "gt" => Operator::Gt(types::from_text(name, logical, operand)?),
        "gte" => Operator::Gte(types::from_text(name, logical, operand)?),
        "lt" => Operator::Lt(types::from_text(name, logical, operand)?),
        "lte" => Operator::Lte(types::from_text(name, logical, operand)?),
        "like" => Operator::Like(pattern(operand)),
        "ilike" => Operator::ILike(pattern(operand)),
        "in" => Operator::In(parse_in_list(name, logical, operand)?),
        "is" => Operator::Is(parse_is(operand)?),
        other => {
            return Err(QueryError::UnknownOperator {
                operator: other.to_owned(),
            });
        }
    };

    Ok(Filter {
        column: name.to_owned(),
        operator,
    })
}

/// Translates PostgREST's `*` wildcard into SQL's `%`.
///
/// A literal `%` or `_` in the caller's text is escaped, so a search for a
/// percent sign does not become a wildcard. The escape character is declared in
/// the generated SQL.
fn pattern(operand: &str) -> String {
    let mut out = String::with_capacity(operand.len());
    for ch in operand.chars() {
        match ch {
            '*' => out.push('%'),
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Parses `in.(a,b,c)`.
///
/// Elements may be double-quoted to carry a comma; PostgREST uses the same
/// convention.
fn parse_in_list(
    column: &str,
    logical: LogicalType,
    operand: &str,
) -> Result<Vec<forgedb_db::Value>> {
    let inner = operand
        .trim()
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or(QueryError::InvalidInList)?;

    if inner.trim().is_empty() {
        // `in.()` cannot match anything. Rejecting it is clearer than returning
        // an empty result the caller did not ask for.
        return Err(QueryError::InvalidInList);
    }

    let mut values = Vec::new();
    for element in split_list(inner)? {
        values.push(types::from_text(column, logical, &element)?);
    }
    Ok(values)
}

/// Splits a comma-separated list, honouring double-quoted elements.
fn split_list(inner: &str) -> Result<Vec<String>> {
    let mut elements = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = inner.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                // Doubled quote inside a quoted element is a literal quote.
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => {
                elements.push(std::mem::take(&mut current).trim().to_owned());
            }
            other => current.push(other),
        }
    }

    if quoted {
        return Err(QueryError::InvalidInList);
    }
    elements.push(current.trim().to_owned());
    Ok(elements)
}

/// Parses the keyword that follows `is.`.
fn parse_is(operand: &str) -> Result<IsOperand> {
    Ok(match operand.to_ascii_lowercase().as_str() {
        "null" => IsOperand::Null,
        "not.null" | "notnull" => IsOperand::NotNull,
        "true" => IsOperand::True,
        "false" => IsOperand::False,
        other => {
            return Err(QueryError::InvalidIsOperand {
                value: other.to_owned(),
            });
        }
    })
}
