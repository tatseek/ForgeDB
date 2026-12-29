//! What reaches the log.
//!
//! The other security tests assert that `Debug` output carries no key
//! material. That is necessary and not sufficient: a secret can reach the log
//! through a `tracing` field, a formatted message, or an error whose `Display`
//! says too much — none of which a `Debug` test would notice.
//!
//! So this suite captures every line the crate emits during a full account
//! lifecycle and searches it for the values that must never appear. It is a
//! deliberately blunt instrument: it does not care *how* a secret got into the
//! log, only that none did.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use forgedb_core::config::{AuthConfig, DatabaseConfig};
use forgedb_db::Database;

/// A writer that keeps everything written to it.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs a full account lifecycle with everything logged, and returns the log
/// alongside the secrets that passed through it.
///
/// Every value in `secrets` is something an attacker reading the log would be
/// able to use directly.
async fn lifecycle() -> (String, Vec<(&'static str, String)>) {
    use tracing_subscriber::layer::SubscriberExt as _;

    let captured = Captured::default();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            // No filter layer: every event the crate emits is captured,
            // whatever its level, so nothing hides behind a verbosity an
            // operator could legitimately turn on.
            .with_writer(captured.clone())
            .with_ansi(false)
            .with_target(true),
    );
    let _guard = tracing::subscriber::set_default(subscriber);

    let dir = tempfile::tempdir().unwrap();
    let database = Database::open(&DatabaseConfig {
        path: dir.path().join("log.db"),
        ..Default::default()
    })
    .await
    .unwrap();

    let password = "a-password-that-must-never-be-logged";
    let jwt_secret = "a-signing-key-that-must-never-be-logged-0123456789";
    let service_key = "a-service-role-key-that-must-never-be-logged";

    database
        .migrate_internal(forgedb_auth::internal_migrations())
        .await
        .unwrap();

    let config = AuthConfig::default();
    let signer = forgedb_auth::TokenSigner::new(
        jwt_secret.as_bytes(),
        config.issuer.clone(),
        config.access_token_ttl_seconds,
    )
    .unwrap();
    let service = forgedb_auth::ServiceRoleKey::from_env(|key| {
        (key == forgedb_auth::SERVICE_ROLE_ENV).then(|| service_key.to_owned())
    });
    let auth = forgedb_auth::AuthService::new(database.clone(), config, signer, service);

    // Signup, sign in, refresh, a wrong password, recovery, reset, logout:
    // every path that handles a credential.
    let session = auth.signup("logged@example.com", password).await.unwrap();
    let signed_in = auth.sign_in("logged@example.com", password).await.unwrap();
    let refreshed = auth.refresh(&signed_in.refresh_token).await.unwrap();
    let _ = auth
        .sign_in("logged@example.com", "the wrong password")
        .await;
    let _ = auth.sign_in("absent@example.com", password).await;
    let recovery = auth.start_recovery("logged@example.com").await.unwrap();
    if let Some(token) = &recovery {
        let _ = auth
            .reset_password(&token.token, "another-password-not-to-log")
            .await;
    }
    let _ = auth.logout(&refreshed.refresh_token).await;

    let mut secrets = vec![
        ("the password", password.to_owned()),
        ("the signing key", jwt_secret.to_owned()),
        ("the service-role key", service_key.to_owned()),
        (
            "the replacement password",
            "another-password-not-to-log".to_owned(),
        ),
        ("a refresh token", session.refresh_token.clone()),
        ("a rotated refresh token", refreshed.refresh_token.clone()),
        ("an access token", refreshed.access_token.clone()),
    ];
    if let Some(token) = recovery {
        secrets.push(("a recovery token", token.token));
    }

    database.close().await;
    std::io::stdout().flush().ok();
    (captured.text(), secrets)
}

#[tokio::test]
async fn no_credential_reaches_the_log_during_a_full_account_lifecycle() {
    let (log, secrets) = lifecycle().await;

    for (what, secret) in &secrets {
        assert!(
            !log.contains(secret.as_str()),
            "{what} reached the log.\n--- log ---\n{log}",
        );
    }
}

/// The capture itself works, or the test above proves nothing.
///
/// A log-scanning test that silently captured nothing would pass forever. This
/// writes a known marker through the same subscriber and insists on finding
/// it, so an empty capture fails loudly instead.
#[tokio::test]
async fn the_capture_would_notice_a_leak() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let captured = Captured::default();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_writer(captured.clone())
            .with_ansi(false),
    );
    let _guard = tracing::subscriber::set_default(subscriber);

    tracing::info!(
        leaked = "a-signing-key-that-must-never-be-logged",
        "pretend leak"
    );

    assert!(
        captured
            .text()
            .contains("a-signing-key-that-must-never-be-logged"),
        "the capture did not record a field it was given, so the leak test is blind",
    );
}
