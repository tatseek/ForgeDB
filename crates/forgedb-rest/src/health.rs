//! Liveness endpoint.
//!
//! The health response deliberately exposes no configuration: it is reachable
//! without authentication, so it must not become a reconnaissance surface.

use std::borrow::Cow;
use std::time::Instant;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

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
    /// Always `"ok"` when the process can serve requests.
    pub status: Cow<'static, str>,
    /// The ForgeDB version this binary was built from.
    pub version: Cow<'static, str>,
    /// Seconds since process start.
    pub uptime_seconds: u64,
}

/// Handles `GET /health`.
pub async fn health(State(state): State<HealthState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: Cow::Borrowed("ok"),
        version: Cow::Borrowed(env!("CARGO_PKG_VERSION")),
        uptime_seconds: state.uptime_seconds(),
    })
}
