//! Moving rows from the source to the target.
//!
//! Values travel as text and are cast on arrival: every placeholder is written
//! `$n::text::<type>`, so PostgreSQL's own input function for each type does
//! the parsing. That keeps one set of rendering rules — the ones already proven
//! against a real server by the Chunk C parity fixtures — instead of a second
//! set hidden inside a binary encoder.
//!
//! The source must not be written to while this runs. Verification would catch
//! the drift as a mismatch rather than reporting success, but a migration is
//! not a backup: quiesce the database first.

use forgedb_db::{Database, Value};
use tokio_postgres::types::ToSql;

use crate::ddl::quote;
use crate::error::Result;
use crate::model::Table;
use crate::value::to_parameter;

/// Rows read from the source in one go.
const READ_BATCH: usize = 1_000;

/// PostgreSQL's hard limit on parameters in one statement.
const MAX_PARAMETERS: usize = 65_535;

/// Copies every row of one table, returning how many were written.
pub async fn copy_table(
    source: &Database,
    target: &crate::target::Target,
    table: &Table,
) -> Result<u64> {
    if table.columns.is_empty() {
        return Ok(0);
    }

    let columns: Vec<String> = table
        .columns
        .iter()
        .map(|column| quote(&column.name))
        .collect();
    let select = format!(
        "SELECT {} FROM {} {}",
        columns.join(", "),
        quote(&table.name),
        order_by(table),
    );

    let per_row = table.columns.len();
    let rows_per_statement = (MAX_PARAMETERS / per_row).clamp(1, READ_BATCH);

    let mut written = 0_u64;
    let mut offset = 0_usize;

    loop {
        let page = source
            .query(
                format!("{select} LIMIT {READ_BATCH} OFFSET {offset}"),
                Vec::new(),
            )
            .await?;
        if page.is_empty() {
            break;
        }
        offset += page.len();

        let mut pending: Vec<Vec<Option<String>>> = Vec::with_capacity(page.len());
        for row in page.iter() {
            let rendered: Vec<Option<String>> = table
                .columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    row.at(index)
                        .and_then(|value| to_parameter(column.target, value))
                })
                .collect();
            pending.push(rendered);
        }

        for chunk in pending.chunks(rows_per_statement) {
            written += insert_chunk(target, table, &columns, chunk).await?;
        }
    }

    Ok(written)
}

async fn insert_chunk(
    target: &crate::target::Target,
    table: &Table,
    columns: &[String],
    rows: &[Vec<Option<String>>],
) -> Result<u64> {
    let mut placeholders = Vec::with_capacity(rows.len());
    let mut parameters: Vec<Option<String>> = Vec::with_capacity(rows.len() * columns.len());
    let mut next = 1_usize;

    for row in rows {
        let mut cells = Vec::with_capacity(columns.len());
        for (index, column) in table.columns.iter().enumerate() {
            // `::text` first so PostgreSQL infers the *parameter* as text; the
            // second cast is then an ordinary text-to-type conversion through
            // the target type's input function.
            cells.push(format!("${next}::text::{}", column.target.as_sql()));
            next += 1;
            parameters.push(row.get(index).cloned().flatten());
        }
        placeholders.push(format!("({})", cells.join(", ")));
    }

    let sql = format!(
        "INSERT INTO {} ({}) VALUES {}",
        quote(&table.name),
        columns.join(", "),
        placeholders.join(", "),
    );

    let bound: Vec<&(dyn ToSql + Sync)> = parameters
        .iter()
        .map(|value| value as &(dyn ToSql + Sync))
        .collect();

    Ok(target.client().execute(&sql, &bound).await?)
}

/// `ORDER BY` for the source side, matching what the target will be asked for.
///
/// Ordering is not needed to copy rows, but copying them in the same order they
/// will later be compared in means a large table is read sequentially twice
/// rather than sorted twice differently.
pub fn order_by(table: &Table) -> String {
    let columns: Vec<String> = table.ordering().iter().map(|name| quote(name)).collect();
    if columns.is_empty() {
        return String::new();
    }
    format!("ORDER BY {}", columns.join(", "))
}

/// The value at `index`, as the source stored it.
pub fn cell<'row>(row: &'row forgedb_db::Row<'row>, index: usize) -> Option<&'row Value> {
    row.at(index)
}
