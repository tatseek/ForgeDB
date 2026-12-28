//! The data API: select, insert, update and delete rows.
//!
//! Handlers here do three things and delegate the rest: resolve the table
//! against the live schema, hand the parameters to `forgedb-sql` for parsing and
//! generation, and render the result. Grammar and SQL generation deliberately
//! live outside this crate so they can be tested without an HTTP request.
//!
//! # Security
//!
//! SQL parameters cannot bind identifiers, so every table and column name is
//! resolved against the live schema before it reaches a statement, and then
//! quoted. A name absent from the schema never reaches SQL. Values are always
//! bound, never formatted.
//!
//! There is no authentication and no row-level security yet: every caller may
//! read and write every table. ForgeDB binds loopback by default for this
//! reason.

use std::collections::BTreeMap;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, http};
use forgedb_db::{Rows, Table, Value};
use forgedb_sql::{
    LogicalType, Returning, Selection, Statement, build_delete, build_insert, build_select,
    build_update, parse_query,
};
use serde_json::{Map, Value as JsonValue};

use crate::error::ApiError;
use crate::prefer;
use crate::state::AppState;

/// Rows returned when a request does not ask for a specific limit, and the
/// largest limit a request may ask for.
///
/// A bound rather than a page size: with `limit` and `offset` a caller can page
/// past it deliberately, but no single request can ask for an unbounded result.
pub const MAX_LIMIT: usize = 1_000;

/// Handles `GET /rest/v1/{table}`.
pub async fn select(
    State(state): State<AppState>,
    Path(table): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Response, ApiError> {
    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;
    let types = logical_types(table, &query.selection)?;

    let Statement { sql, params } = build_select(table, &query, MAX_LIMIT);
    let rows = state.db().query(sql, params).await?;

    Ok(Json(render(&rows, &types)).into_response())
}

/// Handles `POST /rest/v1/{table}`.
pub async fn insert(
    State(state): State<AppState>,
    Path(table): Path<String>,
    headers: HeaderMap,
    body: Result<Json<JsonValue>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let body = read_body(body)?;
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

    let (columns, values) = bind_fields(table, object)?;
    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;

    let Statement { sql, params } =
        build_insert(table, &columns, values, wants_rows.then_some(&selection));

    if wants_rows {
        let types = logical_types(table, &selection)?;
        let rows = state.db().execute_returning(sql, params).await?;
        Ok((StatusCode::CREATED, Json(render(&rows, &types))).into_response())
    } else {
        state.db().execute(sql, params).await?;
        Ok(StatusCode::CREATED.into_response())
    }
}

/// Handles `PATCH /rest/v1/{table}`.
pub async fn update(
    State(state): State<AppState>,
    Path(table): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Result<Json<JsonValue>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let body = read_body(body)?;
    let object = body
        .as_object()
        .ok_or_else(|| ApiError::invalid_body("expected a JSON object of columns to set"))?;
    if object.is_empty() {
        return Err(
            ApiError::invalid_body("no columns to set").with_hint("send {\"column\": value, ...}")
        );
    }

    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;

    let (columns, values) = bind_fields(table, object)?;
    let assignments: Vec<(String, Value)> = columns.into_iter().zip(values).collect();

    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;
    let Statement { sql, params } = build_update(
        table,
        &assignments,
        &query,
        wants_rows.then_some(&selection),
    )?;

    mutate(&state, table, sql, params, wants_rows, &selection).await
}

/// Handles `DELETE /rest/v1/{table}`.
pub async fn delete(
    State(state): State<AppState>,
    Path(table): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;

    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;
    let Statement { sql, params } = build_delete(table, &query, wants_rows.then_some(&selection))?;

    mutate(&state, table, sql, params, wants_rows, &selection).await
}

/// Runs an UPDATE or DELETE and renders the agreed response.
async fn mutate(
    state: &AppState,
    table: &Table,
    sql: String,
    params: Vec<Value>,
    wants_rows: bool,
    selection: &Selection,
) -> Result<Response, ApiError> {
    if wants_rows {
        let types = logical_types(table, selection)?;
        let rows = state.db().execute_returning(sql, params).await?;
        Ok((StatusCode::OK, Json(render(&rows, &types))).into_response())
    } else {
        state.db().execute(sql, params).await?;
        // 204 regardless of how many rows matched, matching PostgREST: a
        // mutation that matched nothing is not an error.
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

/// Parses a raw query string into ordered key/value pairs.
///
/// Order is preserved so that repeated parameters keep their meaning and errors
/// can name the one the caller wrote.
fn query_pairs(raw: Option<&str>) -> Result<Vec<(String, String)>, ApiError> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(Vec::new());
    };
    serde_urlencoded::from_str(raw).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_query",
            "the query string could not be parsed",
        )
    })
}

fn read_body(
    body: Result<Json<JsonValue>, axum::extract::rejection::JsonRejection>,
) -> Result<JsonValue, ApiError> {
    match body {
        Ok(Json(value)) => Ok(value),
        Err(rejection) => {
            // A body over the limit is a 413 from the body-size layer, not a
            // malformed-JSON 400.
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "the request body is too large",
                ));
            }
            Err(ApiError::invalid_body("the request body is not valid JSON")
                .with_details(rejection.body_text()))
        }
    }
}

/// Resolves the logical type of every projected column.
///
/// A column whose declared type ForgeDB cannot map is an error rather than a
/// passthrough: ForgeDB cannot promise migration behaviour for a type it does
/// not understand. Selecting a subset of columns remains a workaround.
fn logical_types(
    table: &Table,
    selection: &Selection,
) -> Result<BTreeMap<String, LogicalType>, ApiError> {
    let names: Vec<&str> = match selection {
        Selection::All => table.columns().iter().map(|column| column.name()).collect(),
        Selection::Columns(columns) => columns.iter().map(String::as_str).collect(),
    };

    let mut types = BTreeMap::new();
    for name in names {
        let Some(column) = table.column(name) else {
            continue;
        };
        types.insert(name.to_owned(), LogicalType::of(column)?);
    }
    Ok(types)
}

/// Validates every field against the schema and converts its value.
fn bind_fields(
    table: &Table,
    object: &Map<String, JsonValue>,
) -> Result<(Vec<String>, Vec<Value>), ApiError> {
    let mut columns = Vec::with_capacity(object.len());
    let mut values = Vec::with_capacity(object.len());

    for (name, raw) in object {
        let column = table
            .column(name)
            .ok_or_else(|| ApiError::undefined_column(table.name(), name))?;
        let logical = LogicalType::of(column)?;
        columns.push(column.name().to_owned());
        values.push(forgedb_sql::from_json(column.name(), logical, raw)?);
    }

    Ok((columns, values))
}

/// Renders a result set as an array of JSON objects, using each column's
/// logical type so the output matches what PostgreSQL would produce.
fn render(rows: &Rows, types: &BTreeMap<String, LogicalType>) -> JsonValue {
    let rendered: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let object: Map<String, JsonValue> = row
                .pairs()
                .map(|(name, value)| {
                    let logical = types.get(name).copied().unwrap_or(LogicalType::Text);
                    (name.to_owned(), forgedb_sql::to_json(logical, value))
                })
                .collect();
            JsonValue::Object(object)
        })
        .collect();
    JsonValue::Array(rendered)
}

/// Methods this route accepts, for `Allow` on a 405.
pub const ALLOWED: &str = "GET, POST, PATCH, DELETE";

/// Returns 405 with an `Allow` header for any other method on a table route.
pub async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(http::header::ALLOW, ALLOWED)],
        Json(serde_json::json!({
            "code": "method_not_allowed",
            "message": "this method is not supported on a table",
            "hint": format!("use one of: {ALLOWED}"),
        })),
    )
        .into_response()
}
