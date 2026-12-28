//! End-to-end checks for the operational endpoints.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::IpAddr;

use forgedb_core::config::{DatabaseConfig, ServerConfig};
use forgedb_db::Database;
use forgedb_rest::health::HealthResponse;
use forgedb_rest::{AppState, Server};

use common::TestServer;

#[tokio::test]
async fn health_reports_ok_with_a_reachable_database() {
    let server = TestServer::start().await;
    let (status, body) = server.get_json("/health").await;

    assert_eq!(status, 200);
    let parsed: HealthResponse = serde_json::from_value(body).expect("health body");
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.database, "ok");
    assert_eq!(parsed.version, env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn health_does_not_disclose_the_database_path() {
    let server = TestServer::start().await;
    let (_, body) = server.request("GET", "/health", None).await;
    let path = server.db.path().display().to_string();
    assert!(
        !body.contains(&path) && !body.contains("test.db"),
        "the health body must not disclose the database path: {body}",
    );
}

#[tokio::test]
async fn unknown_route_is_not_found() {
    let server = TestServer::start().await;
    let (status, _) = server.request("GET", "/nope", None).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let limit = 1024;
    let server = TestServer::start_with(ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        max_body_bytes: limit,
        ..Default::default()
    })
    .await;

    let body = "x".repeat(limit * 4);
    let (status, _) = server
        .request("POST", "/rest/v1/anything", Some(&body))
        .await;
    assert_eq!(
        status, 413,
        "oversized bodies must be rejected before parsing"
    );
}

#[tokio::test]
async fn server_stops_on_shutdown_signal() {
    let dir = tempfile::tempdir().unwrap();
    let db_config = DatabaseConfig {
        path: dir.path().join("s.db"),
        ..Default::default()
    };
    let db = Database::open(&db_config).await.unwrap();
    let server_config = ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        ..Default::default()
    };
    let auth = forgedb_rest::prepare(&db, &forgedb_core::AuthConfig::default(), |_| None)
        .await
        .unwrap();
    let state = AppState::new(db, auth, 0);
    let server = Server::bind(&server_config, state).await.unwrap();

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        server
            .run(async move {
                let _ = rx.await;
            })
            .await
    });
    tx.send(()).expect("signal accepted");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("server exits promptly after shutdown")
        .expect("join succeeds");
    result.expect("clean shutdown is not an error");
}
