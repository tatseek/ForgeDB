//! Tracing subscriber setup.
//!
//! Logs are structured. Nothing in this module formats credentials, tokens or
//! connection strings; callers are responsible for never placing secrets into
//! span fields or event payloads.

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::config::LogConfig;

/// Error returned when telemetry could not be initialised.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// The configured filter directive could not be parsed.
    #[error("invalid log filter `{filter}`")]
    Filter {
        /// The rejected directive.
        filter: String,
    },
    /// A global subscriber was already installed.
    #[error("a tracing subscriber is already installed")]
    AlreadyInitialised,
}

/// Installs the global tracing subscriber for this process.
///
/// `RUST_LOG`, when set, takes precedence over the configured filter so that
/// operators can raise verbosity without editing project files.
pub fn init(config: &LogConfig) -> Result<(), TelemetryError> {
    let filter = match EnvFilter::try_from_default_env() {
        Ok(from_env) => from_env,
        Err(_) => EnvFilter::try_new(&config.filter).map_err(|_| TelemetryError::Filter {
            filter: config.filter.clone(),
        })?,
    };

    let registry = tracing_subscriber::registry().with(filter);
    let installed = if config.json {
        registry
            .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
            .try_init()
    } else {
        registry
            .with(tracing_subscriber::fmt::layer().with_target(true))
            .try_init()
    };

    installed.map_err(|_| TelemetryError::AlreadyInitialised)
}
