//! Typed errors shared across ForgeDB crates.
//!
//! Each layer adds its own error type and converts inward-facing errors at its
//! boundary. Nothing here knows about HTTP; mapping to status codes is the
//! responsibility of `forgedb-rest`.

use std::path::PathBuf;

/// Convenience alias for fallible ForgeDB operations.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors that can arise from the shared foundations.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A configuration file could not be read.
    #[error("could not read config file `{path}`")]
    ConfigRead {
        /// Path that was attempted.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },

    /// A configuration file was read but is not valid.
    #[error("invalid config file `{path}`")]
    ConfigParse {
        /// Path that was attempted.
        path: PathBuf,
        /// Underlying parse failure.
        #[source]
        source: toml::de::Error,
    },

    /// A configuration value is syntactically valid but semantically unusable.
    ///
    /// `value` is deliberately omitted: configuration may carry secrets, and
    /// this error is expected to reach logs.
    #[error("invalid value for config key `{key}`: {reason}")]
    ConfigValue {
        /// Dotted config key, e.g. `server.port`.
        key: String,
        /// Human-readable explanation of why the value was rejected.
        reason: String,
    },

    /// An I/O failure that is not tied to a specific configuration file.
    #[error("i/o error: {context}")]
    Io {
        /// What was being attempted.
        context: String,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
}

impl Error {
    /// Builds an [`Error::ConfigValue`] without constructing the struct by hand.
    pub fn config_value(key: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::ConfigValue {
            key: key.into(),
            reason: reason.into(),
        }
    }

    /// Builds an [`Error::Io`] with surrounding context.
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
