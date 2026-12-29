//! Schema rules ForgeDB enforces that SQLite does not.
//!
//! SQLite stores whatever a `DEFAULT` clause evaluates to. ForgeDB stores
//! timestamps in one fixed-width form so that a text comparison is a
//! chronological comparison ([ADR-0008]), and renders them the way PostgreSQL
//! renders them. A default that produces some *other* spelling therefore
//! writes a value the rest of the system misreads — and misreads silently,
//! which is the part that matters:
//!
//! ```text
//! created TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP   -- 2026-12-29 17:35:15
//! an explicit value                               -- 2026-12-29T17:00:00.000000+00:00
//! ```
//!
//! A space sorts before `T`, so `order=created.asc` puts the later row first,
//! and `created=gt.…T17:30:00+00:00` does not return a row written at 17:35.
//! No error is raised anywhere: the answers are simply wrong.
//!
//! This module turns that into a refusal at startup, with the replacement
//! spelled out. See [ADR-0022].
//!
//! [ADR-0008]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md
//! [ADR-0022]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use forgedb_db::Schema;

use crate::types::LogicalType;

/// The SQLite expression that produces ForgeDB's stored timestamp form.
///
/// `%f` is seconds with milliseconds, so the trailing `000` pads it to the
/// microsecond width PostgreSQL uses.
pub const CANONICAL_NOW: &str = "(strftime('%Y-%m-%dT%H:%M:%f000+00:00','now'))";

/// One column whose default ForgeDB cannot store faithfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaProblem {
    /// The table the column belongs to.
    pub table: String,
    /// The column.
    pub column: String,
    /// The offending default, verbatim.
    pub default: String,
    /// What is wrong, and what to write instead.
    pub detail: String,
}

impl std::fmt::Display for SchemaProblem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}.{} has DEFAULT {}: {}",
            self.table, self.column, self.default, self.detail
        )
    }
}

/// Checks every column's default against the storage convention for its type.
///
/// Returns the problems rather than the first one: an operator fixing a schema
/// wants the whole list, not one per restart.
pub fn check_schema(schema: &Schema) -> Vec<SchemaProblem> {
    let mut problems = Vec::new();

    for name in schema.table_names() {
        let Some(table) = schema.table(name) else {
            continue;
        };
        for column in table.columns() {
            let Some(default) = column.default_expression() else {
                continue;
            };
            // A column whose declared type ForgeDB does not map is already
            // refused elsewhere; nothing to add here.
            let Ok(logical) = LogicalType::of(column) else {
                continue;
            };
            if let Some(detail) = fault(logical, default) {
                problems.push(SchemaProblem {
                    table: name.to_owned(),
                    column: column.name().to_owned(),
                    default: default.to_owned(),
                    detail,
                });
            }
        }
    }

    problems
}

/// What is wrong with `default` on a column of this type, if anything.
fn fault(logical: LogicalType, default: &str) -> Option<String> {
    let trimmed = default.trim().trim_matches(|c| c == '(' || c == ')').trim();

    match logical {
        LogicalType::Timestamp => match trimmed.to_ascii_uppercase().as_str() {
            "CURRENT_TIMESTAMP" => Some(format!(
                "SQLite writes `YYYY-MM-DD HH:MM:SS`, but ForgeDB stores timestamps as \
                 `YYYY-MM-DDTHH:MM:SS.ffffff+00:00` so that ordering and range filters \
                 are correct. Write `DEFAULT {CANONICAL_NOW}` instead."
            )),
            "CURRENT_DATE" | "CURRENT_TIME" => Some(format!(
                "a {} default on a timestamp column stores a partial value. Write \
                 `DEFAULT {CANONICAL_NOW}` instead.",
                trimmed.to_ascii_uppercase()
            )),
            _ => None,
        },
        LogicalType::Date => match trimmed.to_ascii_uppercase().as_str() {
            // CURRENT_DATE already yields YYYY-MM-DD, which is what ForgeDB
            // stores for a date. Nothing to fix.
            "CURRENT_TIMESTAMP" | "CURRENT_TIME" => Some(format!(
                "a {} default on a date column stores a time as well. Write \
                 `DEFAULT CURRENT_DATE` instead.",
                trimmed.to_ascii_uppercase()
            )),
            _ => None,
        },
        _ => None,
    }
}
