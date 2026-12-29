//! TLS, at the wire.
//!
//! Every client here verifies the server's certificate against a root store
//! holding exactly that certificate. Nothing in this file disables
//! verification, because a test that trusts anything proves nothing about a
//! server that presents anything.
//!
//! The failure these tests exist to catch is the quiet one: a server that
//! starts, looks configured, and serves plain HTTP on the port an operator
//! believes is encrypted.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::IpAddr;
use std::path::PathBuf;

use common::{TestServer, bind_outcome, json, self_signed, write_pair};
use forgedb_core::config::ServerConfig;
use forgedb_rest::ServeError;

/// A server config naming these two files, on an ephemeral loopback port.
fn config_for(certificate: Option<PathBuf>, key: Option<PathBuf>) -> ServerConfig {
    ServerConfig {
        host: IpAddr::from([127, 0, 0, 1]),
        port: 0,
        tls_certificate_path: certificate,
        tls_key_path: key,
        ..Default::default()
    }
}

#[tokio::test]
async fn tls_is_off_until_a_certificate_is_configured() {
    let server = TestServer::start().await;
    assert!(server.tls_certificate.is_none());

    // Plain HTTP is served, exactly as before TLS existed.
    let (status, _) = server.request("GET", "/health", None).await;
    assert_eq!(status, 200);

    // And a TLS handshake against that port does not succeed.
    let generated = self_signed("localhost");
    let outcome = server
        .tls_request_trusting("GET", "/health", None, &[], &[generated.der])
        .await;
    assert!(
        outcome.is_err(),
        "a plain HTTP listener must not complete a TLS handshake: {outcome:?}"
    );
}

#[tokio::test]
async fn a_configured_certificate_serves_https() {
    let server = TestServer::start_tls().await;
    let response = server.tls_request("GET", "/health", None, &[]).await;

    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(json(&response.body)["status"], "ok");
}

#[tokio::test]
async fn the_handshake_settles_on_a_modern_version() {
    let server = TestServer::start_tls().await;
    let response = server.tls_request("GET", "/health", None, &[]).await;

    // rustls implements only TLS 1.2 and 1.3, so 1.0 and 1.1 cannot be turned
    // on by configuration at all. A current client should reach 1.3.
    assert_eq!(
        response.protocol,
        Some(rustls::ProtocolVersion::TLSv1_3),
        "expected TLS 1.3, got {:?}",
        response.protocol
    );
}

#[tokio::test]
async fn alpn_offers_http_1_1_and_nothing_it_has_not_tested() {
    let server = TestServer::start_tls().await;
    let roots = server.tls_roots();

    // A client offering `http/1.1` is given it.
    let (_, alpn) = server
        .tls_handshake(&roots, &[b"http/1.1"])
        .await
        .expect("handshake");
    assert_eq!(alpn.as_deref(), Some(&b"http/1.1"[..]));

    // A client offering only h2 is refused, rather than being handed a
    // protocol this project does not test and therefore does not claim.
    let outcome = server.tls_handshake(&roots, &[b"h2"]).await;
    assert!(
        outcome.is_err(),
        "h2 is not advertised, so an h2-only client must not be accepted: {outcome:?}"
    );

    // A client offering neither still connects; ALPN is not mandatory.
    let (_, alpn) = server.tls_handshake(&roots, &[]).await.expect("handshake");
    assert_eq!(alpn, None);
}

#[tokio::test]
async fn plain_http_to_a_tls_port_is_refused_rather_than_served() {
    // The failure that matters: a listener that answers both would let a
    // client silently downgrade to cleartext.
    let server = TestServer::start_tls().await;
    let response = server
        .raw("GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&response);

    assert!(
        !text.contains("HTTP/1.1 200"),
        "cleartext was served on the TLS port: {text:?}"
    );
    assert!(
        !text.contains("\"status\""),
        "a health response reached a cleartext client: {text:?}"
    );
}

#[tokio::test]
async fn a_client_that_does_not_trust_the_certificate_is_refused() {
    // Proves the handshake really is verified, so the passing tests above are
    // not passing because verification is off.
    let server = TestServer::start_tls().await;
    let stranger = self_signed("localhost");

    let outcome = server
        .tls_request_trusting("GET", "/health", None, &[], &[stranger.der])
        .await;
    assert!(
        outcome.is_err(),
        "an untrusted certificate must not be accepted: {outcome:?}"
    );
}

#[tokio::test]
async fn half_a_configuration_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let (certificate, key) = write_pair(dir.path(), &self_signed("localhost"));

    // A certificate with no key would otherwise serve plain HTTP on a port the
    // operator believes is encrypted.
    let outcome = bind_outcome(config_for(Some(certificate.clone()), None)).await;
    assert!(
        matches!(outcome, Err(ServeError::TlsConfig { .. })),
        "{outcome:?}"
    );

    let outcome = bind_outcome(config_for(None, Some(key.clone()))).await;
    assert!(
        matches!(outcome, Err(ServeError::TlsConfig { .. })),
        "{outcome:?}"
    );

    // And the pair together binds, so the two above are not passing by accident.
    bind_outcome(config_for(Some(certificate), Some(key)))
        .await
        .expect("a complete pair binds");
}

#[tokio::test]
async fn a_key_that_does_not_match_the_certificate_refuses_to_start() {
    // Caught at startup by rustls pairing them, rather than at the first
    // handshake a real client attempts.
    let dir = tempfile::tempdir().unwrap();
    let (certificate, _) = write_pair(dir.path(), &self_signed("localhost"));
    let other = self_signed("other.example");
    let stranger_key = dir.path().join("stranger.pem");
    std::fs::write(&stranger_key, &other.key_pem).unwrap();

    let outcome = bind_outcome(config_for(Some(certificate), Some(stranger_key))).await;
    let error = outcome.expect_err("a mismatched pair must not bind");
    assert!(matches!(error, ServeError::Tls { .. }), "{error}");
}

#[tokio::test]
async fn a_file_that_is_not_what_it_claims_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let generated = self_signed("localhost");
    let (certificate, key) = write_pair(dir.path(), &generated);

    // The two swapped: a common paste error, and one that must not start.
    let outcome = bind_outcome(config_for(Some(key.clone()), Some(certificate.clone()))).await;
    assert!(outcome.is_err(), "a swapped pair must not bind");

    // Something that is not PEM at all.
    let junk = dir.path().join("junk.pem");
    std::fs::write(&junk, "this is not a certificate\n").unwrap();
    let outcome = bind_outcome(config_for(Some(junk.clone()), Some(key.clone()))).await;
    assert!(outcome.is_err(), "a junk certificate must not bind");

    let outcome = bind_outcome(config_for(Some(certificate), Some(junk))).await;
    assert!(outcome.is_err(), "a junk key must not bind");
}

#[tokio::test]
async fn a_missing_file_refuses_to_start_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let (certificate, key) = write_pair(dir.path(), &self_signed("localhost"));
    let absent = dir.path().join("absent.pem");

    let outcome = bind_outcome(config_for(Some(absent.clone()), Some(key))).await;
    let error = outcome.expect_err("a missing certificate must not bind");
    let message = format!("{error}: {}", source_chain(&error));
    assert!(message.contains("absent.pem"), "{message}");

    let outcome = bind_outcome(config_for(Some(certificate), Some(absent))).await;
    let error = outcome.expect_err("a missing key must not bind");
    let message = format!("{error}: {}", source_chain(&error));
    assert!(message.contains("absent.pem"), "{message}");
}

#[tokio::test]
async fn an_error_never_carries_the_key_itself() {
    // A key that failed to parse is still a key. Errors reach logs and
    // terminals, so they name the file and say nothing about its contents.
    let dir = tempfile::tempdir().unwrap();
    let (certificate, _) = write_pair(dir.path(), &self_signed("localhost"));
    let secret = "-----BEGIN PRIVATE KEY-----\nSUPERSECRETKEYMATERIAL\n-----END PRIVATE KEY-----\n";
    let key = dir.path().join("broken.pem");
    std::fs::write(&key, secret).unwrap();

    let error = bind_outcome(config_for(Some(certificate), Some(key)))
        .await
        .expect_err("a broken key must not bind");
    let message = format!("{error}: {}", source_chain(&error));
    assert!(
        !message.contains("SUPERSECRETKEYMATERIAL"),
        "the error leaked key material: {message}"
    );
}

#[tokio::test]
async fn tls_grants_nothing_that_http_would_not() {
    // The mirror of the CORS test: encryption protects the channel and decides
    // nothing about who may read what.
    let server = TestServer::start_tls().await;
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

    let response = server.tls_request("GET", "/rest/v1/notes", None, &[]).await;
    assert_eq!(response.status, 403, "{}", response.body);
    assert_eq!(json(&response.body)["code"], "insufficient_privilege");
}

#[tokio::test]
async fn the_whole_api_works_over_tls_not_just_health() {
    let server = TestServer::start_tls().await;
    server
        .migrate(
            1,
            "notes",
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL);",
        )
        .await;

    let created = server
        .tls_request(
            "POST",
            "/rest/v1/notes",
            Some(r#"{"id":1,"body":"over tls"}"#),
            &[("Prefer", "return=representation")],
        )
        .await;
    assert_eq!(created.status, 201, "{}", created.body);

    let read = server
        .tls_request("GET", "/rest/v1/notes?select=body", None, &[])
        .await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(json(&read.body)[0]["body"], "over tls");
}

/// Every `source` under an error, joined, for assertions about the whole chain.
fn source_chain(error: &dyn std::error::Error) -> String {
    let mut parts = Vec::new();
    let mut current = error.source();
    while let Some(error) = current {
        parts.push(error.to_string());
        current = error.source();
    }
    parts.join(": ")
}
