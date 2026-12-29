//! Proving the data that arrived is the data that left.
//!
//! Counting rows is not evidence. This module reads every row back out of both
//! databases, renders each value through a form chosen to be byte-identical
//! across the two engines, and compares digests. A column that silently lost
//! its fractional seconds, or a float that round-tripped through a decimal
//! string and came back one ulp different, fails here.
//!
//! Two digests, because two situations:
//!
//! - A table **with a primary key** has a total order both engines agree on, so
//!   rows are compared in sequence and the digest covers their order as well as
//!   their contents.
//! - A table **without one** has no such order — and ordering by every column
//!   is not dependable when one of them is `json`, which PostgreSQL cannot sort
//!   at all. Those tables get an additive digest instead: each row is hashed,
//!   and the hashes are summed. Order stops mattering, and a duplicated row
//!   still changes the total.

use std::collections::BTreeMap;

use forgedb_db::Database;
use sha2::{Digest as _, Sha256};

use crate::ddl::quote;
use crate::error::Result;
use crate::model::Table;
use crate::pgtype::PostgresType;
use crate::target::Target;
use crate::value::{normalise_target, to_comparison};

/// Rows read per round trip during verification.
const PAGE: usize = 1_000;

/// Separates cells within a row. Outside anything a value can contain.
const CELL: char = '\u{1f}';

/// Separates rows. Likewise.
const ROW: char = '\u{1e}';

/// What one table's comparison found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableVerification {
    /// The table's name.
    pub table: String,
    /// Rows counted on the source.
    pub source_rows: u64,
    /// Rows counted on the target.
    pub target_rows: u64,
    /// Digest of the source's rows.
    pub source_digest: String,
    /// Digest of the target's rows.
    pub target_digest: String,
    /// Whether the digest covers row order as well as contents.
    pub ordered: bool,
    /// NULLs per column on the source.
    pub source_nulls: BTreeMap<String, u64>,
    /// NULLs per column on the target.
    pub target_nulls: BTreeMap<String, u64>,
    /// Whether the primary key holds no duplicates on the target.
    ///
    /// `None` when the table has no primary key.
    pub primary_key_unique: Option<bool>,
}

impl TableVerification {
    /// Whether every check on this table agreed.
    pub fn passed(&self) -> bool {
        self.source_rows == self.target_rows
            && self.source_digest == self.target_digest
            && self.source_nulls == self.target_nulls
            && self.primary_key_unique.unwrap_or(true)
    }

    /// The first disagreement, as a sentence. `None` when everything matched.
    pub fn failure(&self) -> Option<String> {
        if self.source_rows != self.target_rows {
            return Some(format!(
                "the source has {} row(s) and the target {}",
                self.source_rows, self.target_rows
            ));
        }
        if self.source_nulls != self.target_nulls {
            let differing: Vec<String> = self
                .source_nulls
                .iter()
                .filter(|(column, count)| self.target_nulls.get(*column) != Some(count))
                .map(|(column, count)| {
                    format!(
                        "{column} ({count} on the source, {} on the target)",
                        self.target_nulls.get(column).copied().unwrap_or_default()
                    )
                })
                .collect();
            return Some(format!("null counts differ: {}", differing.join(", ")));
        }
        if self.source_digest != self.target_digest {
            return Some(
                "the row digests differ: the data that arrived is not the data that left"
                    .to_owned(),
            );
        }
        if self.primary_key_unique == Some(false) {
            return Some("the primary key holds duplicates on the target".to_owned());
        }
        None
    }
}

/// Reads both sides of one table and compares them.
pub async fn verify_table(
    source: &Database,
    target: &Target,
    table: &Table,
) -> Result<TableVerification> {
    let ordered = !table.primary_key.is_empty();

    let (source_rows, source_digest, source_nulls) = digest_source(source, table, ordered).await?;
    let (target_rows, target_digest, target_nulls) = digest_target(target, table, ordered).await?;
    let primary_key_unique = check_primary_key(target, table).await?;

    Ok(TableVerification {
        table: table.name.clone(),
        source_rows,
        target_rows,
        source_digest,
        target_digest,
        ordered,
        source_nulls,
        target_nulls,
        primary_key_unique,
    })
}

/// Accumulates row hashes, in order or regardless of it.
enum Accumulator {
    /// One running hash over every row in sequence.
    Ordered(Box<Sha256>),
    /// A wrapping sum of per-row hashes, so order cannot affect the result.
    Additive([u64; 4]),
}

impl Accumulator {
    fn new(ordered: bool) -> Self {
        if ordered {
            Self::Ordered(Box::new(Sha256::new()))
        } else {
            Self::Additive([0; 4])
        }
    }

    fn push(&mut self, line: &str) {
        match self {
            Self::Ordered(hasher) => {
                hasher.update(line.as_bytes());
                hasher.update([ROW as u8]);
            }
            Self::Additive(total) => {
                let digest = Sha256::digest(line.as_bytes());
                for (index, slot) in total.iter_mut().enumerate() {
                    let start = index * 8;
                    let mut bytes = [0_u8; 8];
                    bytes.copy_from_slice(&digest[start..start + 8]);
                    *slot = slot.wrapping_add(u64::from_be_bytes(bytes));
                }
            }
        }
    }

    fn finish(self) -> String {
        match self {
            Self::Ordered(hasher) => hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            Self::Additive(total) => total.iter().map(|part| format!("{part:016x}")).collect(),
        }
    }
}

/// Renders one row's cells into a line that cannot be ambiguous.
///
/// A present value is prefixed `+` and an absent one is the single character
/// `-`, so an empty string and a NULL are different lines, and no escaping is
/// needed: the separators are control characters no value can contain.
fn line(cells: &[Option<String>]) -> String {
    let rendered: Vec<String> = cells
        .iter()
        .map(|cell| match cell {
            Some(text) => format!("+{text}"),
            None => "-".to_owned(),
        })
        .collect();
    rendered.join(&CELL.to_string())
}

async fn digest_source(
    source: &Database,
    table: &Table,
    ordered: bool,
) -> Result<(u64, String, BTreeMap<String, u64>)> {
    let columns: Vec<String> = table
        .columns
        .iter()
        .map(|column| quote(&column.name))
        .collect();
    let order = crate::transfer::order_by(table);
    let select = format!(
        "SELECT {} FROM {} {order}",
        columns.join(", "),
        quote(&table.name)
    );

    let mut accumulator = Accumulator::new(ordered);
    let mut nulls: BTreeMap<String, u64> = table
        .columns
        .iter()
        .map(|column| (column.name.clone(), 0))
        .collect();
    let mut rows = 0_u64;
    let mut offset = 0_usize;

    loop {
        let page = source
            .query(format!("{select} LIMIT {PAGE} OFFSET {offset}"), Vec::new())
            .await?;
        if page.is_empty() {
            break;
        }
        offset += page.len();

        for row in page.iter() {
            let cells: Vec<Option<String>> = table
                .columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let rendered = row
                        .at(index)
                        .and_then(|value| to_comparison(column.target, value));
                    if rendered.is_none() {
                        *nulls.entry(column.name.clone()).or_default() += 1;
                    }
                    rendered
                })
                .collect();
            accumulator.push(&line(&cells));
            rows += 1;
        }
    }

    Ok((rows, accumulator.finish(), nulls))
}

async fn digest_target(
    target: &Target,
    table: &Table,
    ordered: bool,
) -> Result<(u64, String, BTreeMap<String, u64>)> {
    let projection: Vec<String> = table
        .columns
        .iter()
        .map(|column| column.target.canonical_sql(&quote(&column.name)))
        .collect();
    let select = format!(
        "SELECT {} FROM {} {}",
        projection.join(", "),
        quote(&table.name),
        target_order_by(table),
    );

    let mut accumulator = Accumulator::new(ordered);
    let mut nulls: BTreeMap<String, u64> = table
        .columns
        .iter()
        .map(|column| (column.name.clone(), 0))
        .collect();
    let mut rows = 0_u64;
    let mut offset = 0_usize;

    loop {
        let page = target
            .client()
            .query(&format!("{select} LIMIT {PAGE} OFFSET {offset}"), &[])
            .await?;
        if page.is_empty() {
            break;
        }
        offset += page.len();

        for row in &page {
            let cells: Vec<Option<String>> = table
                .columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let raw: Option<String> = row.get(index);
                    match raw {
                        Some(text) => Some(normalise_target(column.target, &text)),
                        None => {
                            *nulls.entry(column.name.clone()).or_default() += 1;
                            None
                        }
                    }
                })
                .collect();
            accumulator.push(&line(&cells));
            rows += 1;
        }
    }

    Ok((rows, accumulator.finish(), nulls))
}

/// `ORDER BY` for the target, matched to SQLite's own ordering.
///
/// Three differences have to be closed or the two sides are compared in
/// different orders and every table looks corrupt:
///
/// - text sorts by the database's collation in PostgreSQL and by bytes in
///   SQLite, so text columns are ordered `COLLATE "C"`, which is byte order;
/// - ascending order puts NULLs last in PostgreSQL and first in SQLite;
/// - every term is **qualified with the table name**. The projection renders
///   each column through [`PostgresType::canonical_sql`], and for most types
///   that is a cast such as `"id"::text`, whose output column PostgreSQL still
///   names `id`. A bare `ORDER BY "id"` is matched against output columns
///   first, so it would sort by that *text*: 1, 42, 7 against SQLite's 1, 7,
///   42. A qualified reference is an ordinary expression, never matched
///   against output names, so it always means the stored column.
fn target_order_by(table: &Table) -> String {
    let ordering = table.ordering();
    if ordering.is_empty() {
        return String::new();
    }

    let relation = quote(&table.name);
    let terms: Vec<String> = ordering
        .iter()
        .map(|name| {
            let qualified = format!("{relation}.{}", quote(name));
            let collated = match table.column(name).map(|column| column.target) {
                Some(PostgresType::Text) => format!("{qualified} COLLATE \"C\""),
                _ => qualified,
            };
            format!("{collated} NULLS FIRST")
        })
        .collect();

    format!("ORDER BY {}", terms.join(", "))
}

/// Confirms the primary key holds no duplicates on the target.
///
/// The constraint already guarantees it; asking anyway turns an assumption
/// into a line in the report, and costs one indexed scan.
async fn check_primary_key(target: &Target, table: &Table) -> Result<Option<bool>> {
    if table.primary_key.is_empty() {
        return Ok(None);
    }

    let key: Vec<String> = table.primary_key.iter().map(|name| quote(name)).collect();
    let sql = format!(
        "SELECT count(*), count(DISTINCT ({})) FROM {}",
        key.join(", "),
        quote(&table.name),
    );
    let row = target.client().query_one(&sql, &[]).await?;
    let total: i64 = row.get(0);
    let distinct: i64 = row.get(1);
    Ok(Some(total == distinct))
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::model::Column;

    fn column(name: &str, target: PostgresType) -> Column {
        Column {
            name: name.to_owned(),
            declared_type: String::new(),
            target,
            nullable: true,
            default: None,
        }
    }

    fn table(primary_key: &[&str], columns: Vec<Column>) -> Table {
        Table {
            name: "notes".to_owned(),
            columns,
            primary_key: primary_key.iter().map(|name| (*name).to_owned()).collect(),
            rowid_alias: None,
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
        }
    }

    /// Every ordering term is qualified with the table.
    ///
    /// This is not cosmetic. The projection renders `id` as `"id"::text`, and
    /// an unqualified `ORDER BY "id"` matches that *output* column, sorting
    /// 1, 42, 7 where SQLite sorts 1, 7, 42 — the two sides are then compared
    /// in different orders and a sound migration is reported as corrupt.
    #[test]
    fn ordering_terms_name_the_stored_column_not_the_projection() {
        let table = table(
            &["id"],
            vec![
                column("id", PostgresType::BigInt),
                column("body", PostgresType::Text),
            ],
        );
        assert_eq!(
            target_order_by(&table),
            "ORDER BY \"notes\".\"id\" NULLS FIRST"
        );
    }

    /// Text is ordered by bytes, as SQLite orders it.
    #[test]
    fn text_columns_are_ordered_by_bytes() {
        let table = table(&["body"], vec![column("body", PostgresType::Text)]);
        assert_eq!(
            target_order_by(&table),
            "ORDER BY \"notes\".\"body\" COLLATE \"C\" NULLS FIRST"
        );
    }

    /// A table with no primary key is ordered by every column.
    #[test]
    fn an_unkeyed_table_orders_by_everything_it_has() {
        let table = table(
            &[],
            vec![
                column("a", PostgresType::BigInt),
                column("b", PostgresType::Text),
            ],
        );
        assert_eq!(
            target_order_by(&table),
            "ORDER BY \"notes\".\"a\" NULLS FIRST, \"notes\".\"b\" COLLATE \"C\" NULLS FIRST"
        );
    }

    /// An empty table definition produces no `ORDER BY` at all.
    #[test]
    fn nothing_to_order_by_produces_no_clause() {
        assert!(target_order_by(&table(&[], Vec::new())).is_empty());
    }

    /// A NULL and an empty string are different lines.
    #[test]
    fn an_absent_value_is_distinguishable_from_an_empty_one() {
        assert_ne!(line(&[None]), line(&[Some(String::new())]));
    }
}
