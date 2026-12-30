//! End-to-end checks for the query grammar and full CRUD over HTTP.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{TestServer, json};
use serde_json::json as j;

const ITEMS: &str = "CREATE TABLE items (
    id       INTEGER PRIMARY KEY,
    name     TEXT NOT NULL,
    note     TEXT,
    quantity BIGINT NOT NULL DEFAULT 0,
    active   BOOLEAN NOT NULL DEFAULT 1
)";

async fn seeded() -> TestServer {
    let server = TestServer::start().await;
    server.migrate(1, "items", ITEMS).await;
    for (name, note, quantity, active) in [
        ("apple", Some("red"), 10, true),
        ("banana", Some("yellow"), 5, true),
        ("cherry", None, 20, false),
        ("Damson", Some("purple"), 1, true),
    ] {
        let body = match note {
            Some(note) => j!({"name": name, "note": note, "quantity": quantity, "active": active}),
            None => j!({"name": name, "quantity": quantity, "active": active}),
        };
        let (status, body) = server.post_json("/rest/v1/items", body).await;
        assert_eq!(status, 201, "seed insert failed: {body}");
    }
    server
}

fn names(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|row| row["name"].as_str().expect("name").to_owned())
        .collect()
}

#[tokio::test]
async fn equality_and_inequality_filter_rows() {
    let server = seeded().await;

    let (_, body) = server.get_json("/rest/v1/items?name=eq.apple").await;
    assert_eq!(names(&body), vec!["apple"]);

    let (_, body) = server.get_json("/rest/v1/items?name=neq.apple").await;
    assert_eq!(names(&body).len(), 3);

    let (_, body) = server.get_json("/rest/v1/items?quantity=gt.5").await;
    assert_eq!(names(&body), vec!["apple", "cherry"]);

    let (_, body) = server.get_json("/rest/v1/items?quantity=gte.5").await;
    assert_eq!(names(&body), vec!["apple", "banana", "cherry"]);

    let (_, body) = server.get_json("/rest/v1/items?quantity=lt.5").await;
    assert_eq!(names(&body), vec!["Damson"]);

    let (_, body) = server.get_json("/rest/v1/items?quantity=lte.5").await;
    assert_eq!(names(&body), vec!["banana", "Damson"]);
}

#[tokio::test]
async fn filters_combine_with_and() {
    let server = seeded().await;
    let (_, body) = server
        .get_json("/rest/v1/items?quantity=gte.5&active=is.true")
        .await;
    assert_eq!(names(&body), vec!["apple", "banana"]);
}

/// SQLite's `LIKE` ignores ASCII case by default, which would make `like` and
/// `ilike` the same operator. ForgeDB sets `case_sensitive_like` on every
/// connection so that `like` means what it means in PostgreSQL.
#[tokio::test]
async fn like_is_case_sensitive_and_ilike_is_not() {
    let server = seeded().await;

    // "Damson" contains "am" but not "AM".
    let (_, body) = server.get_json("/rest/v1/items?name=like.*am*").await;
    assert_eq!(names(&body), vec!["Damson"]);

    let (_, body) = server.get_json("/rest/v1/items?name=like.*AM*").await;
    assert_eq!(
        names(&body),
        Vec::<String>::new(),
        "like must not ignore case"
    );

    let (_, body) = server.get_json("/rest/v1/items?name=ilike.*AM*").await;
    assert_eq!(names(&body), vec!["Damson"], "ilike ignores case");

    // "cherry" has no a; the other three do.
    let (_, body) = server.get_json("/rest/v1/items?name=ilike.*a*").await;
    assert_eq!(names(&body), vec!["apple", "banana", "Damson"]);

    let (_, body) = server.get_json("/rest/v1/items?name=like.*D*").await;
    assert_eq!(
        names(&body),
        vec!["Damson"],
        "an uppercase pattern matches only uppercase"
    );
}

#[tokio::test]
async fn like_wildcards_are_asterisks_and_literals_are_escaped() {
    let server = TestServer::start().await;
    server.migrate(1, "items", ITEMS).await;
    server
        .post_json("/rest/v1/items", j!({"name": "100% juice"}))
        .await;
    server
        .post_json("/rest/v1/items", j!({"name": "100 juice"}))
        .await;

    // A literal % must match only the row that contains one.
    let (_, body) = server.get_json("/rest/v1/items?name=like.100%25*").await;
    assert_eq!(
        names(&body),
        vec!["100% juice"],
        "a literal percent is not a wildcard"
    );
}

#[tokio::test]
async fn membership_and_null_checks() {
    let server = seeded().await;

    let (_, body) = server
        .get_json("/rest/v1/items?name=in.(apple,cherry)")
        .await;
    assert_eq!(names(&body), vec!["apple", "cherry"]);

    let (_, body) = server.get_json("/rest/v1/items?note=is.null").await;
    assert_eq!(names(&body), vec!["cherry"]);

    let (_, body) = server.get_json("/rest/v1/items?note=is.not.null").await;
    assert_eq!(names(&body).len(), 3);
}

#[tokio::test]
async fn ordering_limit_and_offset() {
    let server = seeded().await;

    let (_, body) = server.get_json("/rest/v1/items?order=quantity.desc").await;
    assert_eq!(names(&body), vec!["cherry", "apple", "banana", "Damson"]);

    let (_, body) = server
        .get_json("/rest/v1/items?order=quantity.asc&limit=2")
        .await;
    assert_eq!(names(&body), vec!["Damson", "banana"]);

    let (_, body) = server
        .get_json("/rest/v1/items?order=quantity.asc&limit=2&offset=2")
        .await;
    assert_eq!(names(&body), vec!["apple", "cherry"]);
}

#[tokio::test]
async fn select_returns_only_the_requested_columns_in_order() {
    let server = seeded().await;
    let (_, body) = server
        .get_json("/rest/v1/items?select=name,id&name=eq.apple")
        .await;

    let row = &body.as_array().unwrap()[0];
    let keys: Vec<&String> = row.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        vec!["name", "id"],
        "columns come back in the order requested"
    );
}

#[tokio::test]
async fn booleans_render_as_json_booleans() {
    let server = seeded().await;
    let (_, body) = server.get_json("/rest/v1/items?name=eq.cherry").await;
    let row = &body.as_array().unwrap()[0];
    assert_eq!(
        row["active"],
        j!(false),
        "a BOOLEAN column is not an integer in JSON"
    );
    assert_eq!(row["note"], j!(null));
}

#[tokio::test]
async fn patch_updates_only_matching_rows() {
    let server = seeded().await;

    let (status, _) = server
        .send_json(
            "PATCH",
            "/rest/v1/items?name=eq.apple",
            j!({"quantity": 99}),
            &[],
        )
        .await;
    assert_eq!(status, 204, "minimal is the default, matching PostgREST");

    let (_, body) = server.get_json("/rest/v1/items?name=eq.apple").await;
    assert_eq!(body.as_array().unwrap()[0]["quantity"], j!(99));

    let (_, body) = server.get_json("/rest/v1/items?name=eq.banana").await;
    assert_eq!(
        body.as_array().unwrap()[0]["quantity"],
        j!(5),
        "other rows untouched"
    );
}

#[tokio::test]
async fn delete_removes_only_matching_rows() {
    let server = seeded().await;

    let (status, _) = server
        .request("DELETE", "/rest/v1/items?name=eq.apple", None)
        .await;
    assert_eq!(status, 204);

    let (_, body) = server.get_json("/rest/v1/items").await;
    assert_eq!(names(&body).len(), 3);
    assert!(!names(&body).contains(&"apple".to_owned()));
}

/// ForgeDB refuses an unfiltered PATCH or DELETE. This is a deliberate
/// deviation from PostgREST, which applies them to every row.
#[tokio::test]
async fn unfiltered_mutations_are_refused() {
    let server = seeded().await;

    let (status, body) = server.request("DELETE", "/rest/v1/items", None).await;
    assert_eq!(status, 400);
    assert_eq!(json(&body)["code"], j!("unfiltered_mutation"));

    let (status, body) = server
        .send_json("PATCH", "/rest/v1/items", j!({"quantity": 0}), &[])
        .await;
    assert_eq!(status, 400);
    assert_eq!(json(&body)["code"], j!("unfiltered_mutation"));

    // Nothing was changed by either attempt.
    let (_, body) = server.get_json("/rest/v1/items").await;
    assert_eq!(names(&body).len(), 4);
}

#[tokio::test]
async fn prefer_return_representation_returns_affected_rows() {
    let server = seeded().await;
    let prefer = [("Prefer", "return=representation")];

    let (status, body) = server
        .send_json(
            "POST",
            "/rest/v1/items",
            j!({"name": "elderberry"}),
            &prefer,
        )
        .await;
    assert_eq!(status, 201);
    let rows = json(&body);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["name"], j!("elderberry"));
    assert_eq!(rows[0]["quantity"], j!(0), "defaults come back filled in");

    let (status, body) = server
        .send_json(
            "PATCH",
            "/rest/v1/items?name=eq.elderberry",
            j!({"quantity": 7}),
            &prefer,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(json(&body)[0]["quantity"], j!(7));

    let (status, body) = server
        .request_with("DELETE", "/rest/v1/items?name=eq.elderberry", None, &prefer)
        .await;
    assert_eq!(status, 200);
    assert_eq!(json(&body)[0]["name"], j!("elderberry"));
}

#[tokio::test]
async fn a_mutation_that_matches_nothing_is_not_an_error() {
    let server = seeded().await;

    let (status, _) = server
        .send_json(
            "PATCH",
            "/rest/v1/items?name=eq.nothing",
            j!({"quantity": 1}),
            &[],
        )
        .await;
    assert_eq!(
        status, 204,
        "matching no rows is not a failure, as in PostgREST"
    );

    let (status, body) = server
        .request_with(
            "DELETE",
            "/rest/v1/items?name=eq.nothing",
            None,
            &[("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(json(&body), j!([]));
}

#[tokio::test]
async fn bad_grammar_is_reported_with_an_actionable_code() {
    let server = seeded().await;

    let cases = [
        ("/rest/v1/items?name=exotic.x", "undefined_operator"),
        ("/rest/v1/items?nope=eq.1", "undefined_column"),
        ("/rest/v1/items?quantity=gt.abc", "invalid_value"),
        ("/rest/v1/items?limit=abc", "invalid_query"),
        ("/rest/v1/items?limit=99999", "limit_too_large"),
        ("/rest/v1/items?select=nope", "undefined_column"),
        ("/rest/v1/items?order=name.sideways", "invalid_query"),
        ("/rest/v1/items?note=is.maybe", "invalid_query"),
    ];
    for (path, expected) in cases {
        let (status, body) = server.request("GET", path, None).await;
        assert_eq!(status, 400, "{path}");
        assert_eq!(json(&body)["code"], j!(expected), "{path}");
    }
}

#[tokio::test]
async fn an_unsupported_declared_type_is_reported_not_guessed() {
    let server = TestServer::start().await;
    // NUMERIC is exact in PostgreSQL and has no SQLite equivalent.
    server
        .migrate(
            1,
            "money",
            "CREATE TABLE money(id INTEGER PRIMARY KEY, amount NUMERIC(10,2))",
        )
        .await;

    let (status, body) = server.get_json("/rest/v1/money").await;
    assert_eq!(status, 501);
    assert_eq!(body["code"], j!("unsupported_type"));
    assert!(body["message"].as_str().unwrap().contains("NUMERIC"));

    // Selecting only the mappable columns is the documented workaround.
    let (status, _) = server.get_json("/rest/v1/money?select=id").await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn values_are_still_bound_under_the_new_grammar() {
    let server = seeded().await;
    let payload = "x'); DROP TABLE items; --";

    let encoded = payload
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('\'', "%27");
    let (status, body) = server
        .get_json(&format!("/rest/v1/items?name=eq.{encoded}"))
        .await;
    assert_eq!(status, 200);
    assert_eq!(body, j!([]), "the payload is a value that matches nothing");

    // The table is intact.
    let (_, body) = server.get_json("/rest/v1/items").await;
    assert_eq!(names(&body).len(), 4);
}

#[tokio::test]
async fn an_unsupported_method_reports_what_is_allowed() {
    let server = seeded().await;
    let (status, body, head) = server
        .request_full("PUT", "/rest/v1/items", None, &[])
        .await;
    assert_eq!(status, 405);
    assert!(
        head.to_ascii_lowercase().contains("allow:"),
        "a 405 must carry Allow: {head}"
    );
    assert_eq!(json(&body)["code"], j!("method_not_allowed"));
}

// ---------------------------------------------------------------------------
// Boolean composition
// ---------------------------------------------------------------------------

#[tokio::test]
async fn or_returns_the_union_of_its_branches() {
    let server = seeded().await;
    let (status, body) = server
        .get_json("/rest/v1/items?or=(name.eq.apple,quantity.lt.5)&order=name.asc")
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(names(&body), vec!["Damson", "apple"]);
}

#[tokio::test]
async fn a_group_nests_inside_a_group() {
    let server = seeded().await;
    let (_, body) = server
        .get_json(
            "/rest/v1/items?or=(name.eq.cherry,and(active.is.true,quantity.gte.10))&order=name.asc",
        )
        .await;
    assert_eq!(names(&body), vec!["apple", "cherry"]);
}

#[tokio::test]
async fn a_group_and_a_plain_filter_combine_with_and() {
    let server = seeded().await;
    let (_, body) = server
        .get_json("/rest/v1/items?active=is.true&or=(name.eq.cherry,name.eq.apple)")
        .await;
    assert_eq!(
        names(&body),
        vec!["apple"],
        "cherry is inactive, so the AND must exclude it",
    );
}

#[tokio::test]
async fn not_inverts_a_filter_and_a_group() {
    let server = seeded().await;

    let (_, body) = server
        .get_json("/rest/v1/items?quantity=not.gte.10&order=name.asc")
        .await;
    assert_eq!(names(&body), vec!["Damson", "banana"]);

    let (_, body) = server
        .get_json("/rest/v1/items?not.or=(name.eq.apple,name.eq.banana)&order=name.asc")
        .await;
    assert_eq!(names(&body), vec!["Damson", "cherry"]);
}

/// `NOT (col = x)` is NULL, not true, when the column is NULL — so a NULL row
/// is excluded by `eq` and by `not.eq` alike. PostgREST behaves the same way,
/// and a row that vanished from both halves of a partition would otherwise look
/// like a bug in whichever half the caller noticed first.
#[tokio::test]
async fn a_null_column_satisfies_neither_a_filter_nor_its_negation() {
    let server = seeded().await;

    let (_, body) = server.get_json("/rest/v1/items?note=eq.red").await;
    assert_eq!(names(&body), vec!["apple"]);

    let (_, body) = server
        .get_json("/rest/v1/items?note=not.eq.red&order=name.asc")
        .await;
    assert_eq!(
        names(&body),
        vec!["Damson", "banana"],
        "cherry has a NULL note and belongs to neither half",
    );
}

#[tokio::test]
async fn a_malformed_group_is_a_400_that_says_so() {
    let server = seeded().await;

    for bad in [
        "/rest/v1/items?or=name.eq.apple",
        "/rest/v1/items?or=()",
        "/rest/v1/items?or=(name.eq.apple",
    ] {
        let (status, body) = server.get_json(bad).await;
        assert_eq!(status, 400, "`{bad}` should be refused: {body}");
        assert_eq!(body["code"], "invalid_group", "{body}");
    }
}

#[tokio::test]
async fn a_group_nested_past_the_cap_is_refused() {
    let server = seeded().await;

    let mut inner = String::from("id.eq.1");
    for _ in 0..forgedb_sql::MAX_DEPTH {
        inner = format!("and({inner})");
    }
    let (status, body) = server
        .get_json(&format!("/rest/v1/items?or=({inner})"))
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "filter_too_deep", "{body}");
}

#[tokio::test]
async fn a_patch_may_be_filtered_by_a_group() {
    let server = seeded().await;

    let (status, body) = server
        .request_with(
            "PATCH",
            "/rest/v1/items?or=(name.eq.apple,name.eq.banana)",
            Some(&j!({"active": false}).to_string()),
            &[
                ("Content-Type", "application/json"),
                ("Prefer", "return=representation"),
            ],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let rows = json(&body);
    assert_eq!(rows.as_array().unwrap().len(), 2, "{body}");

    let (_, body) = server
        .get_json("/rest/v1/items?active=is.false&order=name.asc")
        .await;
    assert_eq!(names(&body), vec!["apple", "banana", "cherry"]);
}
