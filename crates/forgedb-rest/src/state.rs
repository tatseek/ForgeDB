//! Shared state handed to every handler.

use std::sync::Arc;

use forgedb_auth::AuthService;
use forgedb_db::Database;

use crate::health::HealthState;
use crate::ratelimit::RateLimiter;

/// State available to all routes.
///
/// Cloning is cheap: the database handle is reference-counted, and the
/// authentication service sits behind an `Arc`.
#[derive(Debug, Clone)]
pub struct AppState {
    db: Database,
    health: HealthState,
    auth: Arc<AuthService>,
    limiter: RateLimiter,
}

impl AppState {
    /// Builds application state around an open database and an auth service.
    pub fn new(db: Database, auth: AuthService, auth_rate_limit_per_minute: u32) -> Self {
        Self {
            db,
            health: HealthState::new(),
            auth: Arc::new(auth),
            limiter: RateLimiter::new(auth_rate_limit_per_minute),
        }
    }

    /// The database handle.
    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Process-level health facts.
    pub fn health(&self) -> &HealthState {
        &self.health
    }

    /// Accounts, sessions and token verification.
    pub fn auth(&self) -> &AuthService {
        &self.auth
    }

    /// The limiter guarding the authentication routes.
    pub fn limiter(&self) -> &RateLimiter {
        &self.limiter
    }
}
