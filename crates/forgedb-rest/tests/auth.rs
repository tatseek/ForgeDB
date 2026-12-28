//! The authentication routes, and the ways in they must not offer.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{TestServer, json};
use forgedb_core::AuthConfig;

const PASSWORD: &str = "correct horse battery staple";

#[tokio::test]
async fn signup_returns_a_session_and_never_echoes_the_password() {
    let server = TestServer::start().await;
    let (status, body) = server
        .post_json(
            "/auth/v1/signup",
            serde_json::json!({ "email": "Ada@Example.com", "password": PASSWORD }),
        )
        .await;

    assert_eq!(status, 200, "{body}");
    assert!(
        !body.contains(PASSWORD),
        "the password must not appear anywhere in the response: {body}",
    );

    let value = json(&body);
    assert_eq!(value["token_type"], "bearer");
    assert!(
        value["access_token"]
            .as_str()
            .is_some_and(|token| token.contains('.'))
    );
    assert!(
        value["refresh_token"]
            .as_str()
            .is_some_and(|token| token.len() >= 64)
    );
    assert_eq!(
        value["user"]["email"], "ada@example.com",
        "addresses are normalised, so one address cannot become two accounts",
    );
    assert!(
        value["user"].get("password_hash").is_none(),
        "the stored hash is not part of the public shape",
    );
}

#[tokio::test]
async fn a_second_signup_for_one_address_is_refused() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    let (status, body) = server
        .post_json(
            "/auth/v1/signup",
            serde_json::json!({ "email": "ADA@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(json(&body)["code"], "user_already_exists");
}

#[tokio::test]
async fn a_short_password_and_a_bad_address_are_refused_with_reasons() {
    let server = TestServer::start().await;

    let (status, body) = server
        .post_json(
            "/auth/v1/signup",
            serde_json::json!({ "email": "ada@example.com", "password": "short" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(json(&body)["code"], "weak_password");

    let (status, body) = server
        .post_json(
            "/auth/v1/signup",
            serde_json::json!({ "email": "not-an-address", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(json(&body)["code"], "invalid_email");
}

#[tokio::test]
async fn signup_can_be_switched_off() {
    let server = TestServer::start_auth(AuthConfig {
        signup_enabled: false,
        ..Default::default()
    })
    .await;
    let (status, body) = server
        .post_json(
            "/auth/v1/signup",
            serde_json::json!({ "email": "ada@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(json(&body)["code"], "signup_disabled");
}

#[tokio::test]
async fn a_wrong_password_and_an_unknown_address_answer_identically() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    let (wrong_status, wrong_body) = server
        .post_json(
            "/auth/v1/token?grant_type=password",
            serde_json::json!({ "email": "ada@example.com", "password": "not the password" }),
        )
        .await;
    let (unknown_status, unknown_body) = server
        .post_json(
            "/auth/v1/token?grant_type=password",
            serde_json::json!({ "email": "nobody@example.com", "password": PASSWORD }),
        )
        .await;

    assert_eq!(wrong_status, unknown_status);
    assert_eq!(
        json(&wrong_body),
        json(&unknown_body),
        "a different answer for a known address would enumerate accounts",
    );
    assert_eq!(json(&wrong_body)["code"], "invalid_credentials");
}

#[tokio::test]
async fn the_password_grant_returns_a_working_token() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=password",
            serde_json::json!({ "email": "ada@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let token = json(&body)["access_token"].as_str().unwrap().to_owned();

    let (status, body) = server
        .request_with(
            "GET",
            "/auth/v1/user",
            None,
            &[("Authorization", &format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["email"], "ada@example.com");
}

#[tokio::test]
async fn an_absent_malformed_or_forged_token_is_refused() {
    let server = TestServer::start().await;
    let (token, _, _) = server.sign_up("ada@example.com", PASSWORD).await;

    // No credential at all: a 401, not an anonymous read of somebody's account.
    let (status, _) = server.request("GET", "/auth/v1/user", None).await;
    assert_eq!(status, 401);

    let forged_none = {
        // `alg: none` with the right subject. Accepting this is the classic
        // JWT failure, so it gets its own case.
        let header = base64url(br#"{"alg":"none","typ":"JWT"}"#);
        let claims = base64url(
            br#"{"sub":"someone","role":"authenticated","iss":"forgedb","iat":0,"exp":9999999999,"jti":"x"}"#,
        );
        format!("{header}.{claims}.")
    };

    let mut tampered = token.clone();
    // Flip the last character of the signature.
    let last = tampered.pop().unwrap();
    tampered.push(if last == 'A' { 'B' } else { 'A' });

    for bad in ["", "not-a-token", "a.b.c", &forged_none, &tampered] {
        let (status, body) = server
            .request_with(
                "GET",
                "/auth/v1/user",
                None,
                &[("Authorization", &format!("Bearer {bad}"))],
            )
            .await;
        assert_eq!(status, 401, "token `{bad}` was accepted: {body}");
    }
}

#[tokio::test]
async fn a_token_signed_by_another_server_is_refused() {
    // Two servers, two signing keys. A token is only ever meaningful to the
    // process that signed it.
    let first = TestServer::start().await;
    let second = TestServer::start().await;
    let (token, _, _) = first.sign_up("ada@example.com", PASSWORD).await;
    second.sign_up("ada@example.com", PASSWORD).await;

    let (status, body) = second
        .request_with(
            "GET",
            "/auth/v1/user",
            None,
            &[("Authorization", &format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(status, 401, "a foreign signature must not verify: {body}");
}

#[tokio::test]
async fn refreshing_rotates_the_token_and_replay_revokes_the_family() {
    let server = TestServer::start().await;
    let (_, refresh, _) = server.sign_up("ada@example.com", PASSWORD).await;

    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=refresh_token",
            serde_json::json!({ "refresh_token": refresh }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let rotated = json(&body)["refresh_token"].as_str().unwrap().to_owned();
    assert_ne!(rotated, refresh, "a refresh must issue a new token");

    // Replay of the spent token.
    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=refresh_token",
            serde_json::json!({ "refresh_token": refresh }),
        )
        .await;
    assert_eq!(status, 401, "a spent refresh token must not work: {body}");

    // ...and the replacement is revoked too, because one of the two holders is
    // an attacker and there is no way to tell which.
    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=refresh_token",
            serde_json::json!({ "refresh_token": rotated }),
        )
        .await;
    assert_eq!(status, 401, "replay must revoke the whole family: {body}");
}

#[tokio::test]
async fn logout_ends_the_session_and_says_nothing_about_unknown_tokens() {
    let server = TestServer::start().await;
    let (_, refresh, _) = server.sign_up("ada@example.com", PASSWORD).await;

    let (status, _) = server
        .post_json(
            "/auth/v1/logout",
            serde_json::json!({ "refresh_token": refresh }),
        )
        .await;
    assert_eq!(status, 204);

    let (status, _) = server
        .post_json(
            "/auth/v1/token?grant_type=refresh_token",
            serde_json::json!({ "refresh_token": refresh }),
        )
        .await;
    assert_eq!(status, 401, "a logged-out token must not refresh");

    let (status, _) = server
        .post_json(
            "/auth/v1/logout",
            serde_json::json!({ "refresh_token": "never issued" }),
        )
        .await;
    assert_eq!(status, 204, "an unknown token must not be distinguishable");
}

#[tokio::test]
async fn recovery_answers_the_same_for_known_and_unknown_addresses() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    let (known_status, known_body) = server
        .post_json(
            "/auth/v1/recover",
            serde_json::json!({ "email": "ada@example.com" }),
        )
        .await;
    let (unknown_status, unknown_body) = server
        .post_json(
            "/auth/v1/recover",
            serde_json::json!({ "email": "nobody@example.com" }),
        )
        .await;

    assert_eq!(known_status, 200);
    assert_eq!(unknown_status, 200);
    assert_eq!(json(&known_body), json(&unknown_body));
    assert!(
        !known_body.contains("token"),
        "an anonymous caller must never receive a recovery token: {known_body}",
    );
}

#[tokio::test]
async fn a_service_role_caller_can_collect_a_recovery_token_and_reset_a_password() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    let (status, body) = server
        .send_json(
            "POST",
            "/auth/v1/recover",
            serde_json::json!({ "email": "ada@example.com" }),
            &[("Authorization", &server.service_header())],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let token = json(&body)["recovery"]["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, body) = server
        .post_json(
            "/auth/v1/reset",
            serde_json::json!({ "token": token, "password": "a brand new passphrase" }),
        )
        .await;
    assert_eq!(status, 204, "{body}");

    // The old password no longer works, the new one does.
    let (status, _) = server
        .post_json(
            "/auth/v1/token?grant_type=password",
            serde_json::json!({ "email": "ada@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 400);

    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=password",
            serde_json::json!({ "email": "ada@example.com", "password": "a brand new passphrase" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    // ...and the token cannot be used twice.
    let (status, _) = server
        .post_json(
            "/auth/v1/reset",
            serde_json::json!({ "token": token, "password": "yet another passphrase" }),
        )
        .await;
    assert_eq!(status, 401, "a recovery token must be single use");
}

#[tokio::test]
async fn a_password_reset_revokes_existing_sessions() {
    let server = TestServer::start().await;
    let (_, refresh, _) = server.sign_up("ada@example.com", PASSWORD).await;

    let (_, body) = server
        .send_json(
            "POST",
            "/auth/v1/recover",
            serde_json::json!({ "email": "ada@example.com" }),
            &[("Authorization", &server.service_header())],
        )
        .await;
    let token = json(&body)["recovery"]["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, _) = server
        .post_json(
            "/auth/v1/reset",
            serde_json::json!({ "token": token, "password": "a brand new passphrase" }),
        )
        .await;
    assert_eq!(status, 204);

    let (status, _) = server
        .post_json(
            "/auth/v1/token?grant_type=refresh_token",
            serde_json::json!({ "refresh_token": refresh }),
        )
        .await;
    assert_eq!(
        status, 401,
        "an attacker's session must not survive a reset"
    );
}

#[tokio::test]
async fn auth_routes_are_rate_limited() {
    let server = TestServer::start_auth(AuthConfig {
        rate_limit_per_minute: 3,
        ..Default::default()
    })
    .await;

    let mut statuses = Vec::new();
    for _ in 0..5 {
        let (status, _) = server
            .post_json(
                "/auth/v1/token?grant_type=password",
                serde_json::json!({ "email": "ada@example.com", "password": PASSWORD }),
            )
            .await;
        statuses.push(status);
    }

    assert_eq!(
        statuses.iter().filter(|status| **status == 429).count(),
        2,
        "{statuses:?}"
    );
    assert_eq!(statuses[0], 400, "the first attempts are answered normally");
}

#[tokio::test]
async fn the_auth_tables_are_not_reachable_through_the_data_api() {
    let server = TestServer::start().await;
    server.sign_up("ada@example.com", PASSWORD).await;

    for table in [
        "_forgedb_users",
        "_forgedb_sessions",
        "_forgedb_recovery",
        "_forgedb_policies",
    ] {
        let (status, body) = server
            .request_with(
                "GET",
                &format!("/rest/v1/{table}"),
                None,
                &[("Authorization", &server.service_header())],
            )
            .await;
        assert_eq!(
            status, 404,
            "`{table}` must not be visible even to the service role: {body}",
        );
    }
}

#[tokio::test]
async fn an_unsupported_grant_type_is_named_and_refused() {
    let server = TestServer::start().await;
    let (status, body) = server
        .post_json(
            "/auth/v1/token?grant_type=implicit",
            serde_json::json!({ "email": "ada@example.com" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(json(&body)["code"], "unsupported_grant_type");
}

/// Base64url without padding, as JWT uses.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let indices = [n >> 18, (n >> 12) & 63, (n >> 6) & 63, n & 63];
        for (position, index) in indices.iter().enumerate() {
            if position <= chunk.len() {
                out.push(char::from(ALPHABET[*index as usize]));
            }
        }
    }
    out
}
