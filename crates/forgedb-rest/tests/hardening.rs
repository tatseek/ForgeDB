//! Regressions for defects found by exercising a real project end to end.
//!
//! Both of these were found in Chunk F by scaffolding a project with
//! `forgedb init` and using it the way its README says to. Both produced
//! **silently wrong answers** rather than errors, which is why each one gets a
//! test that fails loudly if the behaviour returns.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TestServer;

/// `UUID PRIMARY KEY` with no default: the caller must supply it.
///
/// SQLite accepts NULL in a primary key. ForgeDB used to pass that through,
/// returning 201 for a row with no key — unaddressable, colliding with
/// nothing, and enough to make `forgedb migrate postgres` refuse the entire
/// database.
#[tokio::test]
async fn an_insert_without_a_primary_key_is_refused_rather_than_stored_as_null() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "notes",
            "CREATE TABLE notes (id UUID PRIMARY KEY, title TEXT NOT NULL);",
        )
        .await;

    let (status, body) = server
        .request("POST", "/rest/v1/notes", Some(r#"{"title":"no key"}"#))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("primary key"), "{body}");

    // An explicit null is the same mistake spelled differently.
    let (status, body) = server
        .request(
            "POST",
            "/rest/v1/notes",
            Some(r#"{"id":null,"title":"explicit null"}"#),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    // The side effect matters as much as the status: nothing was written.
    let (status, body) = server.request("GET", "/rest/v1/notes", None).await;
    assert_eq!(status, 200);
    assert_eq!(body, "[]", "no row may have been stored");
}

/// The key may be omitted exactly when the engine supplies it.
#[tokio::test]
async fn a_key_the_engine_assigns_may_still_be_omitted() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "mixed",
            "CREATE TABLE counters (id INTEGER PRIMARY KEY, label TEXT NOT NULL);
             CREATE TABLE stamped (id TEXT PRIMARY KEY DEFAULT 'fixed', label TEXT NOT NULL);",
        )
        .await;

    // INTEGER PRIMARY KEY is SQLite's rowid alias: it assigns itself.
    let (status, body) = server
        .request("POST", "/rest/v1/counters", Some(r#"{"label":"a"}"#))
        .await;
    assert_eq!(status, 201, "{body}");

    // A primary key with a DEFAULT is supplied by the default.
    let (status, body) = server
        .request("POST", "/rest/v1/stamped", Some(r#"{"label":"b"}"#))
        .await;
    assert_eq!(status, 201, "{body}");

    let (_, body) = server
        .request("GET", "/rest/v1/counters?select=id", None)
        .await;
    assert!(body.contains("\"id\":1"), "the rowid was assigned: {body}");
}

/// A composite key is not a rowid alias, so every part of it is required.
#[tokio::test]
async fn every_column_of_a_composite_key_is_required() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "memberships",
            "CREATE TABLE memberships (
                 team INTEGER NOT NULL, person INTEGER NOT NULL,
                 PRIMARY KEY (team, person));",
        )
        .await;

    // `team INTEGER` is part of a composite key, so SQLite will not fill it
    // in even though it is declared INTEGER.
    let (status, body) = server
        .request("POST", "/rest/v1/memberships", Some(r#"{"person":1}"#))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("team"), "{body}");

    let (status, body) = server
        .request(
            "POST",
            "/rest/v1/memberships",
            Some(r#"{"team":1,"person":2}"#),
        )
        .await;
    assert_eq!(status, 201, "{body}");
}

/// A timestamp default must store ForgeDB's fixed-width form.
///
/// `DEFAULT CURRENT_TIMESTAMP` writes `YYYY-MM-DD HH:MM:SS`. A space sorts
/// before `T`, so a row written that way ordered *before* every explicitly
/// supplied timestamp regardless of when it happened, and a range filter
/// silently excluded it. The schema guard now refuses the schema outright;
/// this test proves the sanctioned spelling behaves.
#[tokio::test]
async fn a_defaulted_timestamp_sorts_and_filters_with_the_explicit_ones() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "events",
            &format!(
                "CREATE TABLE events (
                     id INTEGER PRIMARY KEY,
                     label TEXT NOT NULL,
                     at TIMESTAMPTZ NOT NULL DEFAULT {}
                 );",
                forgedb_sql::CANONICAL_NOW
            ),
        )
        .await;

    // One row far in the past, one far in the future, and one defaulted to now.
    for (label, at) in [
        ("past", "1999-01-01T00:00:00+00:00"),
        ("future", "2099-01-01T00:00:00+00:00"),
    ] {
        let (status, body) = server
            .request(
                "POST",
                "/rest/v1/events",
                Some(&format!(r#"{{"label":"{label}","at":"{at}"}}"#)),
            )
            .await;
        assert_eq!(status, 201, "{body}");
    }
    let (status, body) = server
        .request("POST", "/rest/v1/events", Some(r#"{"label":"now"}"#))
        .await;
    assert_eq!(status, 201, "{body}");

    // Ordering must be chronological, which is only true if the defaulted
    // value shares the stored form.
    let (_, body) = server
        .request("GET", "/rest/v1/events?select=label&order=at.asc", None)
        .await;
    assert_eq!(
        body, r#"[{"label":"past"},{"label":"now"},{"label":"future"}]"#,
        "the defaulted row must sort between the two explicit ones",
    );

    // And a range filter must find it.
    let (_, body) = server
        .request(
            "GET",
            "/rest/v1/events?select=label&at=gt.2000-01-01T00:00:00%2B00:00&order=at.asc",
            None,
        )
        .await;
    assert_eq!(body, r#"[{"label":"now"},{"label":"future"}]"#);
}

/// The defaulted value is rendered the way PostgreSQL renders a timestamp.
#[tokio::test]
async fn a_defaulted_timestamp_is_rendered_like_postgresqls() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "events",
            &format!(
                "CREATE TABLE events (id INTEGER PRIMARY KEY, at TIMESTAMPTZ NOT NULL \
                 DEFAULT {});",
                forgedb_sql::CANONICAL_NOW
            ),
        )
        .await;

    let (status, body) = server
        .request_with(
            "POST",
            "/rest/v1/events",
            Some(r#"{"id":1}"#),
            &[("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 201, "{body}");

    let rendered = body
        .split("\"at\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
        .to_owned();

    // `2026-12-29T17:39:23.904+00:00`: ISO-8601, offset present, `T` separator.
    assert!(
        rendered.contains('T') && rendered.ends_with("+00:00"),
        "a defaulted timestamp must not leak SQLite's own spelling: {rendered}",
    );
    assert!(
        !rendered.contains(' '),
        "a space separator is SQLite's, not PostgreSQL's: {rendered}",
    );
}
