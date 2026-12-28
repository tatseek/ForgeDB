//! End-to-end checks for the HTTP surface.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::IpAddr;

use forgedb_core::config::ServerConfig;
use forgedb_rest::Server;
use forgedb_rest::health::HealthResponse;

/// Binds an ephemeral port so tests never collide with a developer's server.
async fn start() -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let config = ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        ..Default::default()
    };
    let server = Server::bind(&config).await.expect("bind ephemeral port");
    let addr = server.local_addr().expect("read bound address");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        server
            .run(async move {
                let _ = rx.await;
            })
            .await
            .expect("server runs cleanly");
    });
    (addr, tx)
}

#[tokio::test]
async fn health_reports_ok() {
    let (addr, stop) = start().await;

    let body = get_body(&format!("http://{addr}/health")).await;
    let parsed: HealthResponse = serde_json::from_str(body.as_str()).expect("health body is json");
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.version, env!("CARGO_PKG_VERSION"));

    let _ = stop.send(());
}

#[tokio::test]
async fn unknown_route_is_not_found() {
    let (addr, stop) = start().await;
    let status = get_status(&format!("http://{addr}/nope")).await;
    assert_eq!(status, 404);
    let _ = stop.send(());
}

#[tokio::test]
async fn server_stops_on_shutdown_signal() {
    let config = ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        ..Default::default()
    };
    let server = Server::bind(&config).await.expect("bind ephemeral port");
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

#[tokio::test]
async fn oversized_body_is_rejected() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let limit = 1024;
    let config = ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        max_body_bytes: limit,
        ..Default::default()
    };
    let server = Server::bind(&config).await.expect("bind ephemeral port");
    let addr = server.local_addr().expect("read bound address");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = server
            .run(async move {
                let _ = rx.await;
            })
            .await;
    });

    // POST to /health: the body limit must be enforced before routing decides
    // the method is wrong, so an oversized body never reaches a handler.
    let body = "x".repeat(limit * 4);
    let request = format!(
        "POST /health HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read response");
    let status: u16 = response
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    assert_eq!(
        status, 413,
        "oversized body must be rejected, got:\n{response}"
    );

    let _ = tx.send(());
}

// A minimal HTTP/1.1 client, so the test suite does not pull in a client stack
// just to read two endpoints.
async fn raw_request(url: &str) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let rest = url.strip_prefix("http://").expect("http url");
    let (authority, path) = rest.split_once('/').expect("url has a path");
    let mut stream = tokio::net::TcpStream::connect(authority)
        .await
        .expect("connect");
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read response");
    response
}

async fn get_body(url: &str) -> String {
    let response = raw_request(url).await;
    let (_, body) = response
        .split_once("\r\n\r\n")
        .expect("response has a body");
    body.to_owned()
}

async fn get_status(url: &str) -> u16 {
    let response = raw_request(url).await;
    let status_line = response.lines().next().expect("status line");
    status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status")
}
