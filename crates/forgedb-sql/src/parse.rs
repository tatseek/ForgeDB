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

use crate::ast::{
    Condition, Direction, Filter, IsOperand, Nulls, Operator, Ordering, Query, Selection,
};
use crate::error::{QueryError, Result};
use crate::types::{self, LogicalType};

/// Parameter names that are not filters.
const RESERVED: [&str; 8] = [
    "select", "order", "limit", "offset", "and", "or", "not.and", "not.or",
];

/// How deeply `and=` and `or=` groups may nest.
///
/// The parser recurses, and so does dropping the tree it builds, so a depth the
/// caller controls is a denial-of-service vector rather than a matter of taste.
/// Eight is far more than a readable query needs and far less than the stack
/// will take.
pub const MAX_DEPTH: usize = 8;

/// Which way a group combines its members.
#[derive(Debug, Clone, Copy)]
enum Logical {
    And,
    Or,
}

/// Parses query parameters against a table's schema.
///
/// `max_limit` caps `limit=` and is also the implicit limit when none is given,
/// so a request can never ask for an unbounded result set.
pub fn parse_query(table: &Table, params: &[(String, String)], max_limit: usize) -> Result<Query> {
    let mut query = Query::default();
    let mut terms: Vec<Condition> = Vec::new();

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
            "and" => terms.push(parse_group(table, Logical::And, false, key, raw, 1)?),
            "or" => terms.push(parse_group(table, Logical::Or, false, key, raw, 1)?),
            "not.and" => terms.push(parse_group(table, Logical::And, true, key, raw, 1)?),
            "not.or" => terms.push(parse_group(table, Logical::Or, true, key, raw, 1)?),
            _ => terms.push(parse_filter(table, key, raw)?),
        }
    }

    // Several parameters still combine with AND, exactly as several flat
    // filters always have. `?a=eq.1&or=(b.eq.2,c.eq.3)` means `a AND (b OR c)`.
    query.condition = combine(terms);

    debug_assert!(RESERVED.len() == 8);
    Ok(query)
}

/// Combines the top-level terms, without inventing a node for the common cases.
fn combine(mut terms: Vec<Condition>) -> Option<Condition> {
    match terms.len() {
        0 => None,
        1 => Some(terms.remove(0)),
        _ => Some(Condition::All(terms)),
    }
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

/// Parses a group: `and=(a.eq.1,b.eq.2)`, and the `or` and `not.` variants.
///
/// `depth` counts groups, not members, and is checked before recursing rather
/// than after, so a query that is too deep is refused without ever building the
/// tree that would be too deep to drop.
fn parse_group(
    table: &Table,
    logical: Logical,
    negated: bool,
    parameter: &str,
    raw: &str,
    depth: usize,
) -> Result<Condition> {
    if depth > MAX_DEPTH {
        return Err(QueryError::FilterTooDeep { maximum: MAX_DEPTH });
    }

    let inner = raw
        .trim()
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| QueryError::InvalidGroup {
            parameter: parameter.to_owned(),
            reason: "expected a parenthesised list, for example or=(a.eq.1,b.eq.2)".to_owned(),
        })?;

    if inner.trim().is_empty() {
        // An empty group has no meaning: `and=()` is true and `or=()` is false,
        // and neither is what anyone meant to write.
        return Err(QueryError::InvalidGroup {
            parameter: parameter.to_owned(),
            reason: "a group must contain at least one condition".to_owned(),
        });
    }

    let parts = split_terms(inner).ok_or_else(|| QueryError::InvalidGroup {
        parameter: parameter.to_owned(),
        reason: "unbalanced parentheses or quotes".to_owned(),
    })?;

    let mut members = Vec::with_capacity(parts.len());
    for part in parts {
        members.push(parse_element(table, &part, depth)?);
    }

    let group = match logical {
        Logical::And => Condition::All(members),
        Logical::Or => Condition::Any(members),
    };
    Ok(if negated {
        Condition::Not(Box::new(group))
    } else {
        group
    })
}

/// Parses one member of a group: either a nested group or `column.operator.operand`.
fn parse_element(table: &Table, text: &str, depth: usize) -> Result<Condition> {
    let text = text.trim();

    // A nested group is written without the `=`: `or=(a.eq.1,and(b.eq.2,c.eq.3))`.
    // The `(` is what distinguishes a group from a column whose name merely
    // starts with these letters, such as `order_total`.
    for (prefix, logical, negated) in [
        ("not.and", Logical::And, true),
        ("not.or", Logical::Or, true),
        ("and", Logical::And, false),
        ("or", Logical::Or, false),
    ] {
        if let Some(rest) = strip_prefix_ignoring_case(text, prefix)
            && rest.starts_with('(')
        {
            return parse_group(table, logical, negated, prefix, rest, depth + 1);
        }
    }

    let (column, body) = text
        .split_once('.')
        .ok_or_else(|| QueryError::InvalidGroup {
            parameter: text.to_owned(),
            reason: "expected column.operator.value, for example name.eq.sam".to_owned(),
        })?;
    parse_filter(table, column, body)
}

/// Splits a group's members on commas that are not nested or quoted.
///
/// Unlike [`split_list`], the quotes are *kept*: a member such as
/// `id.in.("a,b",c)` is parsed again further down, and that parse needs them.
fn split_terms(inner: &str) -> Option<Vec<String>> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut chars = inner.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                current.push('"');
                chars.next();
            }
            '"' => {
                quoted = !quoted;
                current.push('"');
            }
            '(' if !quoted => {
                depth += 1;
                current.push(ch);
            }
            ')' if !quoted => {
                depth = depth.checked_sub(1)?;
                current.push(ch);
            }
            ',' if !quoted && depth == 0 => terms.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }

    if quoted || depth != 0 {
        return None;
    }
    terms.push(current);
    Some(terms)
}

/// Case-insensitive [`str::strip_prefix`], for keywords only.
fn strip_prefix_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Parses `[not.]operator.operand` against a named column.
///
/// Negation is a wrapper rather than a flag on [`Operator`], so every operator
/// gains `not.` at once and no generator has to remember to check for it.
fn parse_filter(table: &Table, key: &str, raw: &str) -> Result<Condition> {
    let column = table.column(key).ok_or_else(|| QueryError::UnknownColumn {
        table: table.name().to_owned(),
        column: key.to_owned(),
    })?;
    let logical = LogicalType::of(column)?;
    let name = column.name();

    // `is.not.null` keeps its own `not`: only a leading one negates the filter.
    let (negated, body) = match strip_prefix_ignoring_case(raw, "not.") {
        Some(rest) => (true, rest),
        None => (false, raw),
    };

    let (operator_text, operand) =
        body.split_once('.')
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

    let filter = Condition::Filter(Filter {
        column: name.to_owned(),
        operator,
    });
    Ok(if negated {
        Condition::Not(Box::new(filter))
    } else {
        filter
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
