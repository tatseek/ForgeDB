//! End-to-end checks for the data API slice.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TestServer;
use serde_json::json;

const NOTES: &str = "CREATE TABLE notes(
    id    INTEGER PRIMARY KEY,
    title TEXT NOT NULL UNIQUE,
    body  TEXT,
    done  INTEGER NOT NULL DEFAULT 0
)";

async fn server_with_notes() -> TestServer {
    let server = TestServer::start().await;
    server.migrate(1, "notes", NOTES).await;
    server
}

/// The milestone's acceptance test: a request writes a row, and a later request
/// reads it back out of the persistent database file.
#[tokio::test]
async fn a_row_written_over_http_can_be_read_back_over_http() {
    let server = server_with_notes().await;

    let (status, _) = server
        .post_json("/rest/v1/notes", json!({"title": "first", "body": "hello"}))
        .await;
    assert_eq!(status, 201);

    let (status, body) = server.get_json("/rest/v1/notes").await;
    assert_eq!(status, 200);
    let rows = body.as_array().expect("an array of rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["title"], json!("first"));
    assert_eq!(rows[0]["body"], json!("hello"));
    assert_eq!(
        rows[0]["done"],
        json!(0),
        "defaults are applied by the database"
    );
    assert_eq!(rows[0]["id"], json!(1));
}

#[tokio::test]
async fn an_empty_table_returns_an_empty_array() {
    let server = server_with_notes().await;
    let (status, body) = server.get_json("/rest/v1/notes").await;
    assert_eq!(status, 200);
    assert_eq!(body, json!([]));
}

#[tokio::test]
async fn unknown_table_is_404_with_a_structured_error() {
    let server = server_with_notes().await;
    let (status, body) = server.get_json("/rest/v1/nope").await;

    assert_eq!(status, 404);
    assert_eq!(body["code"], json!("undefined_table"));
    assert!(body["message"].as_str().unwrap().contains("nope"));
    assert!(
        body["hint"].is_string(),
        "errors should say what to do next"
    );
}

#[tokio::test]
async fn internal_tables_are_not_reachable() {
    let server = server_with_notes().await;
    let (status, body) = server.get_json("/rest/v1/_forgedb_migrations").await;
    assert_eq!(
        status, 404,
        "ForgeDB's own bookkeeping must not be readable"
    );
    assert_eq!(body["code"], json!("undefined_table"));

    let (status, _) = server
        .post_json("/rest/v1/_forgedb_migrations", json!({"version": 99}))
        .await;
    assert_eq!(status, 404, "nor writable");
}

#[tokio::test]
async fn sqlite_internal_tables_are_not_reachable() {
    let server = server_with_notes().await;
    let (status, _) = server.get_json("/rest/v1/sqlite_master").await;
    assert_eq!(status, 404, "the engine's catalogue must not be readable");
}

#[tokio::test]
async fn unknown_column_is_rejected() {
    let server = server_with_notes().await;
    let (status, body) = server
        .request(
            "POST",
            "/rest/v1/notes",
            Some(&json!({"nope": 1}).to_string()),
        )
        .await;

    assert_eq!(status, 400);
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["code"], json!("undefined_column"));
}

#[tokio::test]
async fn constraint_violation_is_409_without_leaking_driver_text() {
    let server = server_with_notes().await;
    server
        .post_json("/rest/v1/notes", json!({"title": "dup"}))
        .await;
    let (status, body) = server
        .post_json("/rest/v1/notes", json!({"title": "dup"}))
        .await;

    assert_eq!(status, 409);
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["code"], json!("constraint_violation"));
    let message = parsed["message"].as_str().unwrap();
    assert!(
        !message.contains("UNIQUE constraint failed"),
        "the driver's message must not be returned verbatim: {message}",
    );
}

#[tokio::test]
async fn not_null_violation_is_reported_as_a_conflict() {
    let server = server_with_notes().await;
    // `title` is NOT NULL with no default.
    let (status, _) = server
        .post_json("/rest/v1/notes", json!({"body": "orphan"}))
        .await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn malformed_json_is_rejected() {
    let server = server_with_notes().await;
    let (status, body) = server
        .request("POST", "/rest/v1/notes", Some("{not json"))
        .await;
    assert_eq!(status, 400);
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["code"], json!("invalid_body"));
}

#[tokio::test]
async fn non_object_and_empty_bodies_are_rejected() {
    let server = server_with_notes().await;

    let (status, _) = server
        .post_json("/rest/v1/notes", json!([{"title": "a"}]))
        .await;
    assert_eq!(
        status, 400,
        "bulk insert is not supported yet and must not be guessed at"
    );

    let (status, _) = server.post_json("/rest/v1/notes", json!({})).await;
    assert_eq!(status, 400, "an empty row is not a valid insert");
}

#[tokio::test]
async fn nested_values_are_rejected_on_a_text_column() {
    let server = server_with_notes().await;
    // `body` is TEXT. A nested document is a type error, not something to
    // stringify: accepting it would imply JSON support on a TEXT column.
    let (status, body) = server
        .post_json("/rest/v1/notes", json!({"title": "a", "body": {"a": 1}}))
        .await;
    assert_eq!(status, 400);
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["code"], json!("invalid_value"));
    assert!(
        parsed["message"].as_str().unwrap().contains("body"),
        "the column is named"
    );
}

#[tokio::test]
async fn a_json_column_accepts_and_returns_structure() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "docs",
            "CREATE TABLE docs(id INTEGER PRIMARY KEY, payload JSONB)",
        )
        .await;

    let document = json!({"b": [1, 2, {"deep": true}], "a": "x"});
    let (status, _) = server
        .post_json("/rest/v1/docs", json!({"payload": document}))
        .await;
    assert_eq!(status, 201);

    let (status, body) = server.get_json("/rest/v1/docs").await;
    assert_eq!(status, 200);
    assert_eq!(
        body.as_array().unwrap()[0]["payload"],
        document,
        "a JSON column round-trips as structure, not as a string",
    );
}

/// Identifiers cannot be bound as SQL parameters, so they are validated against
/// the schema instead. A name that is not a real table must never reach SQL.
#[tokio::test]
async fn injection_through_the_table_name_is_rejected() {
    let server = server_with_notes().await;
    server
        .post_json("/rest/v1/notes", json!({"title": "survivor"}))
        .await;

    for attempt in [
        "notes\"; DROP TABLE notes; --",
        "notes'; DROP TABLE notes; --",
        "notes UNION SELECT 1",
        "notes--",
    ] {
        let encoded = attempt
            .replace('%', "%25")
            .replace(' ', "%20")
            .replace('"', "%22")
            .replace('\'', "%27")
            .replace(';', "%3B");
        let (status, _) = server
            .request("GET", &format!("/rest/v1/{encoded}"), None)
            .await;
        assert_eq!(
            status, 404,
            "`{attempt}` must be rejected as an unknown table"
        );
    }

    // The table and its row are still there.
    let (status, body) = server.get_json("/rest/v1/notes").await;
    assert_eq!(status, 200);
    assert_eq!(
        body.as_array().unwrap().len(),
        1,
        "no injected statement ran"
    );
}

/// Values are bound, so SQL metacharacters in them are stored as ordinary text.
#[tokio::test]
async fn injection_through_a_value_is_stored_as_data() {
    let server = server_with_notes().await;
    let payload = "x'); DROP TABLE notes; --";

    let (status, _) = server
        .post_json("/rest/v1/notes", json!({"title": payload}))
        .await;
    assert_eq!(status, 201);

    let (status, body) = server.get_json("/rest/v1/notes").await;
    assert_eq!(status, 200);
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["title"],
        json!(payload),
        "the payload is data, not SQL"
    );
}

#[tokio::test]
async fn a_column_named_with_a_quote_is_handled() {
    let server = TestServer::start().await;
    // A legal, awkward identifier: quoting must double the embedded quote.
    server
        .migrate(1, "odd", "CREATE TABLE odd(\"we\"\"ird\" TEXT)")
        .await;

    let (status, _) = server
        .post_json("/rest/v1/odd", json!({"we\"ird": "value"}))
        .await;
    assert_eq!(status, 201);

    let (status, body) = server.get_json("/rest/v1/odd").await;
    assert_eq!(status, 200);
    assert_eq!(body.as_array().unwrap()[0]["we\"ird"], json!("value"));
}

#[tokio::test]
async fn bytea_columns_use_the_postgresql_hex_form() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "blobs",
            "CREATE TABLE blobs(id INTEGER PRIMARY KEY, data BYTEA)",
        )
        .await;

    let (status, _) = server
        .post_json("/rest/v1/blobs", json!({"data": "\\xdeadbeef"}))
        .await;
    assert_eq!(status, 201);

    let (_, body) = server.get_json("/rest/v1/blobs").await;
    assert_eq!(body.as_array().unwrap()[0]["data"], json!("\\xdeadbeef"));

    // Raw text is not silently accepted as binary.
    let (status, _) = server
        .post_json("/rest/v1/blobs", json!({"data": "deadbeef"}))
        .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn null_and_numeric_values_round_trip() {
    let server = server_with_notes().await;
    server
        .post_json(
            "/rest/v1/notes",
            json!({"title": "n", "body": null, "done": 1}),
        )
        .await;

    let (_, body) = server.get_json("/rest/v1/notes").await;
    let row = &body.as_array().unwrap()[0];
    assert!(row["body"].is_null());
    assert_eq!(row["done"], json!(1));
}
