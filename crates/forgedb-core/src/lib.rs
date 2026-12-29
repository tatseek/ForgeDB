//! Shared foundations for ForgeDB: configuration, error types and telemetry setup.
//!
//! This crate is the innermost layer of the workspace. It must not depend on any
//! other ForgeDB crate, on HTTP types, or on a database driver.

pub mod config;
pub mod cors;
pub mod error;
pub mod telemetry;
pub mod tls;

pub use config::{AuthConfig, Config, DatabaseConfig, LogConfig, ServerConfig};
pub use cors::{CorsPolicy, Origin, OriginError};
pub use error::{Error, Result};
pub use tls::{TlsConfigError, TlsPaths};
