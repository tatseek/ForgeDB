//! Liveness endpoint.
//!
//! The health response deliberately exposes no configuration: it is reachable
//! without authentication, so it must not become a reconnaissance surface. It
//! reports the database file's *reachability*, never its path.

use std::borrow::Cow;
use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// Process-level facts shared with health handlers.
#[derive(Debug, Clone)]
pub struct HealthState {
    started_at: Instant,
}

impl HealthState {
    /// Records the process start time as "now".
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
        }
    }

    /// Seconds elapsed since [`HealthState::new`] was called.
    pub fn uptime_seconds(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }
}

impl Default for HealthState {
    fn default() -> Self {
        Self::new()
    }
}

/// Body returned by `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// `"ok"` when the process and its database are both serving,
    /// `"degraded"` when the database cannot be reached.
    pub status: Cow<'static, str>,
    /// The ForgeDB version this binary was built from.
    pub version: Cow<'static, str>,
    /// Seconds since process start.
    pub uptime_seconds: u64,
    /// Whether a trivial query against the embedded database succeeded.
    pub database: Cow<'static, str>,
}

/// Handles `GET /health`.
///
/// Performs a real query rather than reporting on pool bookkeeping: a pool can
/// look healthy while the file underneath it has gone away.
pub async fn health(State(state): State<AppState>) -> Response {
    let reachable = match state.db().ping().await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(error = %error, "health check could not reach the database");
            false
        }
    };

    let body = HealthResponse {
        status: Cow::Borrowed(if reachable { "ok" } else { "degraded" }),
        version: Cow::Borrowed(env!("CARGO_PKG_VERSION")),
        uptime_seconds: state.health().uptime_seconds(),
        database: Cow::Borrowed(if reachable { "ok" } else { "unreachable" }),
    };

    // A degraded process is still running, but a load balancer must be able to
    // take it out of rotation on status code alone.
    let status = if reachable {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(body)).into_response()
}
