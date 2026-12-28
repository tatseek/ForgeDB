//! Bringing a database up to the state the server expects.
//!
//! One function, used by the CLI and by the tests, so that a test server and a
//! real server are configured the same way. A test that passed against a
//! differently-built server would be worth very little for an authorization
//! boundary.

use forgedb_auth::{AuthService, ServiceRoleKey, TokenSigner};
use forgedb_core::AuthConfig;
use forgedb_db::{Database, DbError, Migration};

/// Applies ForgeDB's own migrations and builds the authentication service.
///
/// `lookup` reads environment variables. Taking it as an argument keeps tests
/// from having to mutate the process environment, which is racy when they run
/// in parallel.
pub async fn prepare<F>(
    database: &Database,
    config: &AuthConfig,
    lookup: F,
) -> Result<AuthService, BootstrapError>
where
    F: Fn(&str) -> Option<String> + Copy,
{
    let mut migrations: Vec<Migration> = forgedb_rls::internal_migrations();
    migrations.extend(forgedb_auth::internal_migrations());
    database.migrate_internal(migrations).await?;

    let signer = TokenSigner::from_env(
        lookup,
        config.issuer.clone(),
        config.access_token_ttl_seconds,
    )
    .map_err(|error| BootstrapError::Auth(error.to_string()))?;

    Ok(AuthService::new(
        database.clone(),
        config.clone(),
        signer,
        ServiceRoleKey::from_env(lookup),
    ))
}

/// A failure while preparing the server.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootstrapError {
    /// ForgeDB's own migrations could not be applied.
    #[error("internal migrations failed")]
    Migrate(#[from] DbError),
    /// The authentication service could not be built.
    #[error("authentication could not be configured: {0}")]
    Auth(String),
}
