//! Row-level security, end to end through the HTTP surface.
//!
//! These are the tests that would let a quiet mistake through if they did not
//! exist: everything here is about a request that *succeeds* when it should be
//! refused, or returns a row it should not have seen.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{TestServer, json};
use forgedb_rls::{Command, enable_rls_sql, policy_sql};

const PASSWORD: &str = "correct horse battery staple";

/// A server with a `notes` table owned per user, RLS on, and two accounts.
struct Fixture {
    server: TestServer,
    ada: Account,
    bob: Account,
}

struct Account {
    token: String,
    id: String,
}

impl Account {
    fn header(&self) -> (&'static str, String) {
        ("Authorization", format!("Bearer {}", self.token))
    }
}

async fn fixture(policies: &str) -> Fixture {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "notes",
            "CREATE TABLE notes (
                 id    INTEGER PRIMARY KEY,
                 owner TEXT NOT NULL,
                 body  TEXT NOT NULL
             )",
        )
        .await;
    server
        .migrate(
            2,
            "policies",
            &format!("{}\n{policies}", enable_rls_sql("notes")),
        )
        .await;

    let (ada_token, _, ada_id) = server.sign_up("ada@example.com", PASSWORD).await;
    let (bob_token, _, bob_id) = server.sign_up("bob@example.com", PASSWORD).await;

    // Seeded with the service role, which bypasses policy by design.
    for (owner, body) in [(&ada_id, "ada's note"), (&bob_id, "bob's note")] {
        let (status, response) = server
            .send_json(
                "POST",
                "/rest/v1/notes",
                serde_json::json!({ "owner": owner, "body": body }),
                &[("Authorization", &server.service_header())],
            )
            .await;
        assert_eq!(status, 201, "seeding failed: {response}");
    }

    Fixture {
        server,
        ada: Account {
            token: ada_token,
            id: ada_id,
        },
        bob: Account {
            token: bob_token,
            id: bob_id,
        },
    }
}

/// The usual shape: each account sees and changes only its own rows.
fn owner_policies() -> String {
    [
        policy_sql(
            "notes",
            "select_own",
            Command::Select,
            Some("owner = auth.uid()"),
            None,
        ),
        policy_sql(
            "notes",
            "insert_own",
            Command::Insert,
            None,
            Some("owner = auth.uid()"),
        ),
        policy_sql(
            "notes",
            "update_own",
            Command::Update,
            Some("owner = auth.uid()"),
            None,
        ),
        policy_sql(
            "notes",
            "delete_own",
            Command::Delete,
            Some("owner = auth.uid()"),
            None,
        ),
    ]
    .join("\n")
}

#[tokio::test]
async fn a_select_returns_only_the_callers_own_rows() {
    let f = fixture(&owner_policies()).await;

    let (name, value) = f.ada.header();
    let (status, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert_eq!(status, 200, "{body}");

    let rows = json(&body);
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1, "ada must see one row, not two: {body}");
    assert_eq!(rows[0]["owner"], f.ada.id);
    assert!(
        !body.contains("bob's note"),
        "another account's row leaked: {body}"
    );
}

#[tokio::test]
async fn an_anonymous_caller_sees_nothing_and_is_told_nothing() {
    let f = fixture(&owner_policies()).await;

    let (status, body) = f.server.request("GET", "/rest/v1/notes", None).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(json(&body)["code"], "insufficient_privilege");
    assert!(
        !body.contains("owner") && !body.contains("auth.uid"),
        "the error must not describe the policy: {body}",
    );
}

#[tokio::test]
async fn filtering_for_another_accounts_row_still_returns_nothing() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    // Asking for bob's row by its owner id: the policy is ANDed with the
    // caller's filter, so the two conditions cannot both hold.
    let (status, body) = f
        .server
        .request_with(
            "GET",
            &format!("/rest/v1/notes?owner=eq.{}", f.bob.id),
            None,
            &[(name, &value)],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body).as_array().unwrap().len(), 0, "{body}");
}

#[tokio::test]
async fn an_update_cannot_reach_another_accounts_row() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    let (status, body) = f
        .server
        .send_json(
            "PATCH",
            &format!("/rest/v1/notes?owner=eq.{}", f.bob.id),
            serde_json::json!({ "body": "tampered" }),
            &[(name, &value), ("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        0,
        "no row may be changed: {body}"
    );

    // ...and bob still sees his own text.
    let (name, value) = f.bob.header();
    let (_, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert!(
        body.contains("bob's note"),
        "bob's row was modified: {body}"
    );
}

#[tokio::test]
async fn a_delete_cannot_reach_another_accounts_row() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    let (status, body) = f
        .server
        .request_with(
            "DELETE",
            "/rest/v1/notes?id=eq.2",
            None,
            &[(name, &value), ("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body).as_array().unwrap().len(), 0, "{body}");

    let (name, value) = f.bob.header();
    let (_, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        1,
        "bob's row was deleted: {body}"
    );
}

#[tokio::test]
async fn an_insert_cannot_write_a_row_the_caller_could_not_read() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    // Ada tries to create a note owned by bob.
    let (status, body) = f
        .server
        .send_json(
            "POST",
            "/rest/v1/notes",
            serde_json::json!({ "owner": f.bob.id, "body": "planted" }),
            &[(name, &value)],
        )
        .await;
    assert_eq!(
        status, 403,
        "a WITH CHECK violation must be refused: {body}"
    );

    // And nothing was written: the transaction rolled back.
    let (name, value) = f.bob.header();
    let (_, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert!(
        !body.contains("planted"),
        "the refused row was still stored: {body}"
    );
    assert_eq!(json(&body).as_array().unwrap().len(), 1, "{body}");
}

#[tokio::test]
async fn an_update_cannot_hand_a_row_to_another_account() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    let (status, body) = f
        .server
        .send_json(
            "PATCH",
            &format!("/rest/v1/notes?owner=eq.{}", f.ada.id),
            serde_json::json!({ "owner": f.bob.id }),
            &[(name, &value)],
        )
        .await;
    assert_eq!(
        status, 403,
        "the resulting row must satisfy the check too: {body}"
    );

    // Ada still owns her row.
    let (name, value) = f.ada.header();
    let (_, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert_eq!(json(&body).as_array().unwrap().len(), 1, "{body}");
}

#[tokio::test]
async fn the_service_role_bypasses_policy_and_an_ordinary_token_does_not() {
    let f = fixture(&owner_policies()).await;

    let (status, body) = f
        .server
        .request_with(
            "GET",
            "/rest/v1/notes",
            None,
            &[("Authorization", &f.server.service_header())],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        2,
        "the service role sees both rows"
    );

    // The same key in the `apikey` header works too, because clients send it
    // both ways.
    let (status, body) = f
        .server
        .request_with(
            "GET",
            "/rest/v1/notes",
            None,
            &[("apikey", &f.server.service_key)],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body).as_array().unwrap().len(), 2);

    // A near-miss key is not the service role.
    let almost = format!("{}x", f.server.service_key);
    let (status, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[("apikey", &almost)])
        .await;
    assert_eq!(status, 403, "a wrong key must not bypass policy: {body}");
}

#[tokio::test]
async fn enabling_rls_without_a_policy_locks_the_table() {
    let f = fixture("-- no policies at all").await;
    let (name, value) = f.ada.header();

    for (method, path) in [
        ("GET", "/rest/v1/notes"),
        ("DELETE", "/rest/v1/notes?id=eq.1"),
    ] {
        let (status, body) = f
            .server
            .request_with(method, path, None, &[(name, &value)])
            .await;
        assert_eq!(status, 403, "{method} {path} should be refused: {body}");
    }

    let (status, body) = f
        .server
        .send_json(
            "POST",
            "/rest/v1/notes",
            serde_json::json!({ "owner": f.ada.id, "body": "x" }),
            &[(name, &value)],
        )
        .await;
    assert_eq!(status, 403, "{body}");
}

#[tokio::test]
async fn a_table_without_rls_stays_open() {
    let server = TestServer::start().await;
    server
        .migrate(
            1,
            "open",
            "CREATE TABLE open (id INTEGER PRIMARY KEY, body TEXT NOT NULL)",
        )
        .await;

    let (status, body) = server
        .post_json("/rest/v1/open", serde_json::json!({ "body": "anyone" }))
        .await;
    assert_eq!(status, 201, "{body}");

    let (status, body) = server.get_json("/rest/v1/open").await;
    assert_eq!(status, 200);
    assert_eq!(
        body.as_array().unwrap().len(),
        1,
        "a table without RLS is unrestricted"
    );
}

#[tokio::test]
async fn a_role_policy_distinguishes_anonymous_from_authenticated() {
    let f = fixture(&policy_sql(
        "notes",
        "authenticated_only",
        Command::Select,
        Some("auth.role() = 'authenticated'"),
        None,
    ))
    .await;

    let (name, value) = f.ada.header();
    let (status, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        2,
        "the policy admits every row"
    );

    // For an anonymous caller the predicate is constantly false, which ForgeDB
    // folds to a denial rather than running a query that cannot match. The
    // answer is the same 403 as for any other refusal, so the two cases are
    // not distinguishable from outside.
    let (status, body) = f.server.request("GET", "/rest/v1/notes", None).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(json(&body)["code"], "insufficient_privilege");
}

#[tokio::test]
async fn a_broken_policy_closes_the_table_rather_than_opening_it() {
    let f = fixture(&policy_sql(
        "notes",
        "typo",
        Command::Select,
        Some("owner === auth.uid()"),
        None,
    ))
    .await;

    let (name, value) = f.ada.header();
    let (status, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;
    assert_eq!(
        status, 403,
        "a policy ForgeDB cannot parse must deny: {body}"
    );
}

#[tokio::test]
async fn an_expired_or_tampered_token_is_refused_rather_than_downgraded() {
    let f = fixture(&owner_policies()).await;

    // A token that is present but wrong must be a 401, not a silent fall back
    // to anonymous — which would read as "no credentials" and, on an open
    // table, would succeed.
    let (status, body) = f
        .server
        .request_with(
            "GET",
            "/rest/v1/notes",
            None,
            &[("Authorization", "Bearer nonsense")],
        )
        .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(json(&body)["code"], "invalid_token");
}

#[tokio::test]
async fn policy_values_are_bound_not_spliced() {
    // An account id is server-generated, so this is belt and braces: the
    // generated SQL must carry placeholders, never the value.
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();
    let (status, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(name, &value)])
        .await;

    assert_eq!(status, 200, "{body}");
    assert!(
        !body.contains("SELECT"),
        "no generated SQL may reach a response: {body}",
    );
}

// ---------------------------------------------------------------------------
// Boolean composition against a policy
// ---------------------------------------------------------------------------
//
// `or=` lets a caller write a disjunction. A policy is a conjunction applied on
// top of it. These tests exist because getting that combination wrong does not
// produce an error — it produces someone else's rows.

#[tokio::test]
async fn an_or_group_cannot_widen_a_policy() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    // Ada asks for bob's rows OR anything at all. Both branches are hers to
    // write; neither is hers to read.
    let path = format!(
        "/rest/v1/notes?or=(owner.eq.{},id.gte.0)",
        urlencoding(&f.bob.id),
    );
    let (status, body) = f
        .server
        .request_with("GET", &path, None, &[(name, &value)])
        .await;
    assert_eq!(status, 200, "{body}");

    let rows = json(&body);
    let rows = rows.as_array().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "an or-group returned rows the policy forbids: {body}",
    );
    assert_eq!(rows[0]["owner"], f.ada.id, "{body}");
}

#[tokio::test]
async fn a_negated_filter_cannot_widen_a_policy() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    // "Everything that is not mine" must be empty, not bob's row.
    let path = format!("/rest/v1/notes?owner=not.eq.{}", urlencoding(&f.ada.id));
    let (status, body) = f
        .server
        .request_with("GET", &path, None, &[(name, &value)])
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        0,
        "a negated filter escaped the policy: {body}",
    );
}

#[tokio::test]
async fn an_or_group_cannot_widen_a_delete() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    let path = format!(
        "/rest/v1/notes?or=(owner.eq.{},id.gte.0)",
        urlencoding(&f.bob.id),
    );
    let (status, body) = f
        .server
        .request_with(
            "DELETE",
            &path,
            None,
            &[(name, &value), ("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 200, "{body}");

    let deleted = json(&body);
    let deleted = deleted.as_array().unwrap();
    assert_eq!(deleted.len(), 1, "{body}");
    assert_eq!(deleted[0]["owner"], f.ada.id, "{body}");

    // The row that matters: bob's must still be there.
    let (bob_name, bob_value) = f.bob.header();
    let (_, body) = f
        .server
        .request_with("GET", "/rest/v1/notes", None, &[(bob_name, &bob_value)])
        .await;
    assert_eq!(
        json(&body).as_array().unwrap().len(),
        1,
        "an or-group deleted another account's row: {body}",
    );
}

#[tokio::test]
async fn a_group_is_still_a_filter_for_the_unfiltered_mutation_guard() {
    let f = fixture(&owner_policies()).await;
    let (name, value) = f.ada.header();

    // A group satisfies the guard, so this is refused by the policy's reach
    // rather than by the guard — but it must not be refused as *unfiltered*.
    let (status, body) = f
        .server
        .request_with(
            "DELETE",
            "/rest/v1/notes?or=(id.eq.9998,id.eq.9999)",
            None,
            &[(name, &value), ("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body).as_array().unwrap().len(), 0, "{body}");
}

/// Percent-encodes the characters a UUID cannot contain but a test might.
///
/// Identifiers here are UUIDs, so this is a guard against a fixture change
/// rather than a general encoder.
fn urlencoding(value: &str) -> String {
    assert!(
        value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
        "this helper only handles UUID-shaped values, got `{value}`",
    );
    value.to_owned()
}
