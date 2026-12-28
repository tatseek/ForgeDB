//! The data API: read and insert rows.
//!
//! This is a deliberately minimal slice. It supports selecting every column of
//! a table and inserting one row. Filtering, ordering, column selection,
//! pagination, `PATCH` and `DELETE` belong to the query-engine milestone and
//! are absent rather than half-present.
//!
//! # Security
//!
//! SQL parameters cannot bind identifiers, so every table and column name is
//! resolved against the live schema before it reaches a statement, and is then
//! quoted. A name that is not in the schema never reaches SQL at all. Values are
//! always bound, never formatted.
//!
//! There is no authentication or row-level security yet: every caller may read
//! and write every table. ForgeDB binds loopback by default for this reason.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use forgedb_db::{Rows, Table, Value};
use serde_json::{Map, Value as JsonValue};

use crate::error::ApiError;
use crate::json;
use crate::state::AppState;

/// Rows returned by a single unfiltered read.
///
/// A hard cap, not a page size: without `limit` and `offset` there is no way to
/// reach past it, so an unbounded read of a large table cannot exhaust memory.
/// Pagination arrives with the query engine.
pub const READ_LIMIT: usize = 1_000;

/// Handles `GET /rest/v1/{table}`.
pub async fn select(
    State(state): State<AppState>,
    Path(table): Path<String>,
) -> Result<Response, ApiError> {
    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let sql = format!("SELECT * FROM {} LIMIT {}", table.quoted_name(), READ_LIMIT);
    let rows = state.db().query(sql, Vec::new()).await?;

    Ok(Json(rows_to_json(&rows)).into_response())
}

/// Handles `POST /rest/v1/{table}`.
///
/// Takes a flat JSON object and inserts one row.
pub async fn insert(
    State(state): State<AppState>,
    Path(table): Path<String>,
    body: Result<Json<JsonValue>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::invalid_body("the request body is not valid JSON")
            .with_details(rejection.body_text())
    })?;

    let object = body.as_object().ok_or_else(|| {
        ApiError::invalid_body("expected a JSON object describing one row")
            .with_hint("send {\"column\": value, ...}; bulk insert is planned")
    })?;

    if object.is_empty() {
        return Err(
            ApiError::invalid_body("the row has no fields").with_hint("send at least one column")
        );
    }

    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let (columns, values) = bind_columns(table, object)?;
    let placeholders = (1..=values.len())
        .map(|n| format!("?{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        table.quoted_name(),
        columns.join(", "),
        placeholders,
    );

    state.db().execute(sql, values).await?;
    Ok(StatusCode::CREATED.into_response())
}

/// Validates every field against the schema and binds its value.
///
/// Returns quoted column names, which is only sound because each one was found
/// in the schema first.
fn bind_columns(
    table: &Table,
    object: &Map<String, JsonValue>,
) -> Result<(Vec<String>, Vec<Value>), ApiError> {
    let mut columns = Vec::with_capacity(object.len());
    let mut values = Vec::with_capacity(object.len());

    for (name, raw) in object {
        let column = table
            .column(name)
            .ok_or_else(|| ApiError::undefined_column(table.name(), name))?;
        columns.push(column.quoted_name());
        values.push(json::from_json(name, raw)?);
    }

    Ok((columns, values))
}

/// Renders a result set as an array of JSON objects, PostgREST-style.
fn rows_to_json(rows: &Rows) -> JsonValue {
    let rendered: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let object: Map<String, JsonValue> = row
                .pairs()
                .map(|(name, value)| (name.to_owned(), json::to_json(value)))
                .collect();
            JsonValue::Object(object)
        })
        .collect();
    JsonValue::Array(rendered)
}
