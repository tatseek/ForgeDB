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
//! Every handler resolves the caller's identity and then an
//! [`Access`](forgedb_sql::Access) decision before it builds a statement. The
//! `build_*` functions take that decision as an argument, so a handler that
//! skipped the step would not compile.
//!
//! Policies are read from the database on each request, alongside the schema
//! read that was already there. That costs two small indexed queries and buys
//! the property that enabling a policy takes effect immediately rather than at
//! the next restart. Caching it is future work, and would need an invalidation
//! story that cannot fail open.

use std::collections::BTreeMap;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, http};
use forgedb_db::{DbError, Rows, Table, Value};
use forgedb_rls::{Command, Identity, PolicyStore};
use forgedb_sql::{
    Access, LogicalType, Returning, Selection, Statement, build_delete, build_insert, build_select,
    build_update, parse_query,
};
use serde_json::{Map, Value as JsonValue};

use crate::error::ApiError;
use crate::identity;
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
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let schema = state.db().schema().await?;
    let table = schema
        .table(&table)
        .ok_or_else(|| ApiError::undefined_table(&table))?;

    let Authorized { access, .. } =
        authorize(&state, table.name(), Command::Select, &headers).await?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;
    let types = logical_types(table, &query.selection)?;

    let Statement { sql, params } = build_select(table, &query, MAX_LIMIT, &access)?;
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

    let Authorized { access, check, .. } =
        authorize(&state, table.name(), Command::Insert, &headers).await?;

    require_primary_key(table, object)?;
    let (columns, values) = bind_fields(table, object)?;
    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;

    // A `WITH CHECK` policy needs the row the database actually stored,
    // defaults included, so the statement returns it even when the caller did
    // not ask for it.
    let returning = (wants_rows || check_predicate(&check).is_some()).then_some(&selection);
    let Statement { sql, params } = build_insert(table, &columns, values, returning, &access)?;

    let rows = run_checked(&state, sql, params, &check).await?;

    if wants_rows {
        let types = logical_types(table, &selection)?;
        Ok((StatusCode::CREATED, Json(render(&rows, &types))).into_response())
    } else {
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

    let Authorized { access, check, .. } =
        authorize(&state, table.name(), Command::Update, &headers).await?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;

    let (columns, values) = bind_fields(table, object)?;
    let assignments: Vec<(String, Value)> = columns.into_iter().zip(values).collect();

    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;
    let returning = (wants_rows || check_predicate(&check).is_some()).then_some(&selection);
    let Statement { sql, params } = build_update(table, &assignments, &query, returning, &access)?;

    let rows = run_checked(&state, sql, params, &check).await?;
    render_mutation(table, &rows, wants_rows, &selection, StatusCode::NO_CONTENT)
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

    let Authorized { access, .. } =
        authorize(&state, table.name(), Command::Delete, &headers).await?;

    let params = query_pairs(raw_query.as_deref())?;
    let query = parse_query(table, &params, MAX_LIMIT)?;

    let wants_rows = prefer::returning(&headers) == Returning::Representation;
    let selection = Selection::All;
    let Statement { sql, params } =
        build_delete(table, &query, wants_rows.then_some(&selection), &access)?;

    // A delete removes rows rather than producing them, so there is nothing
    // for a `WITH CHECK` to inspect; the `USING` predicate already limited
    // which rows the statement could reach.
    let rows = state.db().execute_returning(sql, params).await?;
    render_mutation(table, &rows, wants_rows, &selection, StatusCode::NO_CONTENT)
}

/// What a caller may do with one table, for one statement kind.
struct Authorized {
    /// The verified caller. Kept for logging and future auditing.
    #[allow(dead_code, reason = "retained for the audit log planned in Chunk F")]
    identity: Identity,
    /// Which existing rows the statement may reach.
    access: Access,
    /// Which resulting rows the statement may leave behind.
    check: Access,
}

/// Resolves the caller and the policy decision for one request.
///
/// Both halves come from `forgedb-rls`, which is the only place that turns
/// policies into decisions. This function does not interpret policies; it
/// carries the answer.
async fn authorize(
    state: &AppState,
    table: &str,
    command: Command,
    headers: &HeaderMap,
) -> Result<Authorized, ApiError> {
    let identity = identity::resolve(state.auth(), headers)?;
    let policies = PolicyStore::load(state.db()).await.map_err(|error| {
        tracing::error!(%error, "policies could not be read; refusing the request");
        ApiError::access_denied()
    })?;

    let access = forgedb_rls::resolve(&policies, table, command, &identity);
    let check = forgedb_rls::resolve_check(&policies, table, command, &identity);
    Ok(Authorized {
        identity,
        access,
        check,
    })
}

/// The predicate a `WITH CHECK` must satisfy, if there is one.
fn check_predicate(check: &Access) -> Option<&forgedb_sql::Predicate> {
    match check {
        Access::Restricted(predicate) => Some(predicate),
        Access::Unrestricted | Access::Denied => None,
    }
}

/// Runs a writing statement, rolling it back if policy refuses the result.
///
/// The check runs against the row the database produced, after defaults and
/// triggers, inside the same transaction as the write. A row that fails it was
/// never visible to any other reader.
async fn run_checked(
    state: &AppState,
    sql: String,
    params: Vec<Value>,
    check: &Access,
) -> Result<Rows, ApiError> {
    if matches!(check, Access::Denied) {
        return Err(ApiError::access_denied());
    }

    let Some(predicate) = check_predicate(check) else {
        return Ok(state.db().execute_returning(sql, params).await?);
    };

    let predicate = predicate.clone();
    let rows = state
        .db()
        .transaction(move |transaction| {
            let rows = transaction.query(&sql, &params)?;
            for row in rows.iter() {
                if !predicate.matches(&row) {
                    return Err(DbError::Aborted {
                        reason: "a policy refused the resulting row".to_owned(),
                    });
                }
            }
            Ok(rows)
        })
        .await?;
    Ok(rows)
}

/// Renders the response for an UPDATE or DELETE.
fn render_mutation(
    table: &Table,
    rows: &Rows,
    wants_rows: bool,
    selection: &Selection,
    empty_status: StatusCode,
) -> Result<Response, ApiError> {
    if wants_rows {
        let types = logical_types(table, selection)?;
        return Ok((StatusCode::OK, Json(render(rows, &types))).into_response());
    }
    // 204 regardless of how many rows matched, matching PostgREST: a mutation
    // that matched nothing is not an error.
    Ok(empty_status.into_response())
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
/// Refuses an insert that would leave a primary key empty.
///
/// SQLite accepts NULL in a `PRIMARY KEY` column — a documented quirk kept for
/// backwards compatibility — so without this check `POST` with the key omitted
/// returns 201 and stores a row that nothing can address, that collides with
/// no other, and that makes the whole database unmigratable: PostgreSQL will
/// not accept such a row, and `forgedb migrate postgres` refuses before it
/// starts.
///
/// The one key a caller may omit is SQLite's `INTEGER PRIMARY KEY`, which the
/// engine fills in, and any key carrying a `DEFAULT`.
fn require_primary_key(table: &Table, object: &Map<String, JsonValue>) -> Result<(), ApiError> {
    for column in table.columns() {
        // An ordinary NOT NULL column without a default is left to SQLite's
        // own constraint, which reports it for UPDATE as well.
        if column.is_optional() || !column.primary_key() {
            continue;
        }
        if object.get(column.name()).is_none_or(JsonValue::is_null) {
            return Err(ApiError::invalid_body(format!(
                "column `{}` is the primary key and has no default, so it must be supplied",
                column.name()
            ))
            .with_hint(
                "SQLite would store NULL here; ForgeDB refuses, because such a row cannot \
                 be addressed and cannot be migrated to PostgreSQL",
            ));
        }
    }
    Ok(())
}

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
