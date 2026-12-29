//! Cross-origin resource sharing, at the wire.
//!
//! CORS decides what a *browser* lets a script on another origin read. It is
//! not an access control: every check ForgeDB makes still runs, and these tests
//! say so explicitly, because the failure that matters here is an operator who
//! adds an origin and believes they have also granted something.
//!
//! The header assertions are case-insensitive. Casing is hyperium's business,
//! and a test that pinned it would be testing the wrong project.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::IpAddr;

use common::{TestServer, bind_outcome, has_any_cors_header, header, json};
use forgedb_core::config::ServerConfig;
use forgedb_core::cors::CorsPolicy;

const APP: &str = "https://app.example.com";

/// A server allowing exactly the origins given.
async fn server_allowing(origins: &[&str]) -> TestServer {
    TestServer::start_with(ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        cors_allowed_origins: origins.iter().map(|o| (*o).to_owned()).collect(),
        ..Default::default()
    })
    .await
}

/// The `Access-Control-Allow-Origin` of a GET carrying `origin`.
async fn allow_origin_for(server: &TestServer, origin: &str) -> Option<String> {
    let (_, _, head) = server
        .request_full("GET", "/health", None, &[("Origin", origin)])
        .await;
    header(&head, "access-control-allow-origin").map(str::to_owned)
}

/// A preflight for `method` from `origin`.
async fn preflight(server: &TestServer, origin: &str, method: &str) -> (u16, String) {
    let (status, _, head) = server
        .request_full(
            "OPTIONS",
            "/rest/v1/notes",
            None,
            &[
                ("Origin", origin),
                ("Access-Control-Request-Method", method),
                ("Access-Control-Request-Headers", "authorization"),
            ],
        )
        .await;
    (status, head)
}

#[tokio::test]
async fn cors_is_off_until_an_origin_is_configured() {
    // The default must behave exactly as ForgeDB did before CORS existed: not
    // a permissive policy, and not an empty one — no header at all.
    let server = TestServer::start().await;

    let (status, _, head) = server
        .request_full("GET", "/health", None, &[("Origin", APP)])
        .await;
    assert_eq!(status, 200);
    assert!(
        !has_any_cors_header(&head),
        "a default server must send no CORS header: {head}"
    );

    let (_, head) = preflight(&server, APP, "POST").await;
    assert!(
        !has_any_cors_header(&head),
        "a default server must not answer a preflight either: {head}"
    );
}

#[tokio::test]
async fn a_listed_origin_may_read_the_response() {
    let server = server_allowing(&[APP]).await;

    let (status, body, head) = server
        .request_full("GET", "/health", None, &[("Origin", APP)])
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        header(&head, "access-control-allow-origin"),
        Some(APP),
        "{head}"
    );

    // Without `Vary: Origin` a shared cache could hand one origin's permission
    // to another, which would undo the whole policy.
    let vary = header(&head, "vary")
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(vary.contains("origin"), "expected Vary: Origin, got {head}");
}

#[tokio::test]
async fn an_origin_that_is_not_listed_gets_no_permission() {
    let server = server_allowing(&[APP]).await;

    // Each of these is a near miss an operator might assume is covered: a
    // suffix, a prefix, the other scheme, and a port.
    for origin in [
        "https://evil.example",
        "https://app.example.com.evil.example",
        "https://evil.example/app.example.com",
        "http://app.example.com",
        "https://app.example.com:8443",
        "https://sub.app.example.com",
        "null",
    ] {
        assert_eq!(
            allow_origin_for(&server, origin).await,
            None,
            "{origin} must not be granted access"
        );
    }

    // And the listed origin still is, so the test above is not passing because
    // the policy matches nothing at all.
    assert_eq!(
        allow_origin_for(&server, APP).await.as_deref(),
        Some(APP),
        "the listed origin must still be allowed"
    );
}

#[tokio::test]
async fn a_preflight_names_the_methods_and_headers_the_api_actually_uses() {
    let server = server_allowing(&[APP]).await;
    let (status, head) = preflight(&server, APP, "PATCH").await;

    assert!(
        (200..300).contains(&status),
        "a preflight must be answered, got {status}: {head}"
    );
    assert_eq!(header(&head, "access-control-allow-origin"), Some(APP));

    let methods = header(&head, "access-control-allow-methods")
        .unwrap_or_default()
        .to_ascii_uppercase();
    for method in ["GET", "POST", "PATCH", "DELETE", "OPTIONS"] {
        assert!(methods.contains(method), "{method} missing from {methods}");
    }
    assert!(
        !methods.contains("PUT"),
        "PUT is not served, so it must not be advertised: {methods}"
    );

    let headers = header(&head, "access-control-allow-headers")
        .unwrap_or_default()
        .to_ascii_lowercase();
    for name in ["authorization", "apikey", "content-type", "prefer"] {
        assert!(headers.contains(name), "{name} missing from {headers}");
    }

    assert_eq!(
        header(&head, "access-control-max-age"),
        Some("600"),
        "{head}"
    );
}

#[tokio::test]
async fn a_preflight_from_an_unlisted_origin_is_answered_with_nothing() {
    let server = server_allowing(&[APP]).await;
    let (_, head) = preflight(&server, "https://evil.example", "DELETE").await;
    assert_eq!(
        header(&head, "access-control-allow-origin"),
        None,
        "a preflight must not grant what a request would not: {head}"
    );
}

#[tokio::test]
async fn credentials_are_never_allowed() {
    // ForgeDB authenticates with headers, never cookies, so there is no ambient
    // credential to allow — and allowing them would forbid `*` besides.
    let server = server_allowing(&[APP]).await;

    let (_, _, head) = server
        .request_full("GET", "/health", None, &[("Origin", APP)])
        .await;
    assert_eq!(header(&head, "access-control-allow-credentials"), None);

    let (_, head) = preflight(&server, APP, "POST").await;
    assert_eq!(header(&head, "access-control-allow-credentials"), None);

    let any = server_allowing(&["*"]).await;
    let (_, _, head) = any
        .request_full("GET", "/health", None, &[("Origin", APP)])
        .await;
    assert_eq!(header(&head, "access-control-allow-credentials"), None);
}

#[tokio::test]
async fn a_wildcard_allows_every_origin_and_says_so_literally() {
    let server = server_allowing(&["*"]).await;

    for origin in [APP, "https://evil.example", "http://localhost:3000"] {
        assert_eq!(
            allow_origin_for(&server, origin).await.as_deref(),
            Some("*"),
            "`*` must answer {origin} with `*`, never with the origin itself"
        );
    }
}

#[tokio::test]
async fn an_allowed_origin_still_has_to_authenticate() {
    // The failure this guards against: an operator adds their front end to the
    // list and believes they have granted it access to the data. CORS tells a
    // browser what it may *read*; it decides nothing about what is served.
    let server = server_allowing(&[APP]).await;
    server
        .migrate(
            1,
            "notes",
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, owner TEXT NOT NULL, body TEXT);",
        )
        .await;
    server
        .enable_rls(
            "notes",
            2,
            &forgedb_rls::policy_sql(
                "notes",
                "own",
                forgedb_rls::Command::All,
                Some("owner = auth.uid()"),
                None,
            ),
        )
        .await;

    let (status, body, head) = server
        .request_full("GET", "/rest/v1/notes", None, &[("Origin", APP)])
        .await;
    assert_eq!(
        status, 403,
        "a listed origin must not bypass policy: {body}"
    );
    assert_eq!(json(&body)["code"], "insufficient_privilege");

    // The refusal itself is still readable by the page, which is what makes an
    // error message useful rather than an opaque network failure.
    assert_eq!(header(&head, "access-control-allow-origin"), Some(APP));
}

#[tokio::test]
async fn the_allow_header_is_exposed_so_a_405_can_be_read() {
    let server = server_allowing(&[APP]).await;
    let (status, _, head) = server
        .request_full("PUT", "/rest/v1/notes", None, &[("Origin", APP)])
        .await;
    assert_eq!(status, 405);

    let exposed = header(&head, "access-control-expose-headers")
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(exposed.contains("allow"), "{head}");
}

#[tokio::test]
async fn a_request_without_an_origin_is_untouched() {
    // Server-to-server traffic — curl, another service — carries no `Origin`
    // and must not acquire CORS headers it has no use for.
    let server = server_allowing(&[APP]).await;
    let (status, _, head) = server.request_full("GET", "/health", None, &[]).await;
    assert_eq!(status, 200);
    assert_eq!(header(&head, "access-control-allow-origin"), None, "{head}");
}

#[tokio::test]
async fn the_layer_is_absent_rather_than_inert_when_cors_is_off() {
    assert!(forgedb_rest::cors::layer(&CorsPolicy::Disabled).is_none());
    assert!(forgedb_rest::cors::layer(&CorsPolicy::AnyOrigin).is_some());
}

#[tokio::test]
async fn binding_refuses_a_policy_that_could_never_match() {
    // `Config::validate` catches this first, but `Server::bind` is a public
    // entry point of its own and must not be the place a typo becomes silence.
    let outcome = bind_outcome(ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        cors_allowed_origins: vec!["https://app.example.com/".to_owned()],
        ..Default::default()
    })
    .await;
    let error = outcome.expect_err("a trailing slash must not bind");
    assert!(
        matches!(error, forgedb_rest::ServeError::Cors { .. }),
        "{error}"
    );

    // And a good policy binds, so the test above is not passing by accident.
    bind_outcome(ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        cors_allowed_origins: vec![APP.to_owned()],
        ..Default::default()
    })
    .await
    .expect("a valid policy binds");
}
