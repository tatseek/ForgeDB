//! Configuration loading: TOML file, then environment overrides.
//!
//! Precedence, lowest to highest: built-in defaults, the TOML file, environment
//! variables. Environment variables use the `FORGEDB_` prefix with underscores
//! for nesting, e.g. `FORGEDB_SERVER_PORT`.
//!
//! Secrets (signing keys, database credentials) are intentionally *not* loadable
//! from the TOML file. They are read from the environment only, so that a
//! project's committed config can never carry them.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The default config file name inside a ForgeDB project directory.
pub const DEFAULT_CONFIG_FILE: &str = "forgedb.toml";

const ENV_PREFIX: &str = "FORGEDB_";

/// Top-level ForgeDB configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// HTTP listener settings.
    pub server: ServerConfig,
    /// Embedded database settings.
    pub database: DatabaseConfig,
    /// Logging settings.
    pub log: LogConfig,
}

/// HTTP listener settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    /// Address to bind. Defaults to loopback so a fresh project is not exposed.
    pub host: IpAddr,
    /// TCP port to bind.
    pub port: u16,
    /// Maximum accepted request body size, in bytes.
    pub max_body_bytes: usize,
    /// How long to wait for in-flight requests during graceful shutdown.
    pub shutdown_grace_seconds: u64,
}

/// Embedded database settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DatabaseConfig {
    /// Path to the embedded database file, relative to the project root.
    pub path: PathBuf,
    /// Directory holding `NNNN_name.sql` migrations, relative to the project root.
    pub migrations_path: PathBuf,
    /// How long a statement waits for a competing writer before failing.
    ///
    /// SQLite permits one writer at a time. ForgeDB serialises its own writes,
    /// so this governs contention with processes outside ForgeDB.
    pub busy_timeout_ms: u64,
    /// Maximum concurrent read connections. Writes always use a single
    /// dedicated connection, so this bounds readers only.
    pub max_readers: usize,
}

/// Logging settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LogConfig {
    /// Tracing filter directive, e.g. `info` or `forgedb_rest=debug,info`.
    pub filter: String,
    /// Emit newline-delimited JSON instead of human-readable output.
    pub json: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: IpAddr::from([127, 0, 0, 1]),
            port: 8080,
            max_body_bytes: 1024 * 1024,
            shutdown_grace_seconds: 10,
        }
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("forgedb.db"),
            migrations_path: PathBuf::from("migrations"),
            busy_timeout_ms: 5_000,
            max_readers: 4,
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            filter: "info".to_owned(),
            json: false,
        }
    }
}

impl Config {
    /// Loads configuration from `path` if it exists, then applies environment
    /// overrides. A missing file is not an error: defaults are used.
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text, path)?,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(source) => {
                return Err(Error::ConfigRead {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        config.apply_env(|key| std::env::var(key).ok())?;
        config.validate()?;
        Ok(config)
    }

    /// Parses configuration from TOML text, without environment overrides.
    pub fn from_toml(text: &str, path: &Path) -> Result<Self> {
        toml::from_str(text).map_err(|source| Error::ConfigParse {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Applies `FORGEDB_*` overrides, reading variables through `lookup`.
    ///
    /// Taking a lookup closure keeps this unit-testable without mutating the
    /// process environment, which is racy across parallel tests.
    pub fn apply_env<F>(&mut self, lookup: F) -> Result<()>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |suffix: &str| lookup(&format!("{ENV_PREFIX}{suffix}"));

        if let Some(raw) = get("SERVER_HOST") {
            self.server.host = raw
                .parse()
                .map_err(|_| Error::config_value("server.host", "expected an IP address"))?;
        }
        if let Some(raw) = get("SERVER_PORT") {
            self.server.port = raw
                .parse()
                .map_err(|_| Error::config_value("server.port", "expected a port in 0..=65535"))?;
        }
        if let Some(raw) = get("SERVER_MAX_BODY_BYTES") {
            self.server.max_body_bytes = raw.parse().map_err(|_| {
                Error::config_value("server.max_body_bytes", "expected a byte count")
            })?;
        }
        if let Some(raw) = get("SERVER_SHUTDOWN_GRACE_SECONDS") {
            self.server.shutdown_grace_seconds = raw.parse().map_err(|_| {
                Error::config_value("server.shutdown_grace_seconds", "expected a second count")
            })?;
        }
        if let Some(raw) = get("DATABASE_PATH") {
            self.database.path = PathBuf::from(raw);
        }
        if let Some(raw) = get("DATABASE_MIGRATIONS_PATH") {
            self.database.migrations_path = PathBuf::from(raw);
        }
        if let Some(raw) = get("DATABASE_BUSY_TIMEOUT_MS") {
            self.database.busy_timeout_ms = raw.parse().map_err(|_| {
                Error::config_value("database.busy_timeout_ms", "expected a millisecond count")
            })?;
        }
        if let Some(raw) = get("DATABASE_MAX_READERS") {
            self.database.max_readers = raw.parse().map_err(|_| {
                Error::config_value("database.max_readers", "expected a connection count")
            })?;
        }
        if let Some(raw) = get("LOG_FILTER") {
            self.log.filter = raw;
        }
        if let Some(raw) = get("LOG_JSON") {
            self.log.json = parse_bool(&raw)
                .ok_or_else(|| Error::config_value("log.json", "expected true or false"))?;
        }
        Ok(())
    }

    /// Rejects values that parse but cannot produce a working server.
    pub fn validate(&self) -> Result<()> {
        if self.server.port == 0 {
            return Err(Error::config_value("server.port", "must not be 0"));
        }
        if self.server.max_body_bytes == 0 {
            return Err(Error::config_value(
                "server.max_body_bytes",
                "must be greater than 0",
            ));
        }
        if self.database.path.as_os_str().is_empty() {
            return Err(Error::config_value("database.path", "must not be empty"));
        }
        if self.database.max_readers == 0 {
            return Err(Error::config_value(
                "database.max_readers",
                "must be greater than 0",
            ));
        }
        if self.log.filter.trim().is_empty() {
            return Err(Error::config_value("log.filter", "must not be empty"));
        }
        Ok(())
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn defaults_bind_loopback_only() {
        let config = Config::default();
        assert!(
            config.server.host.is_loopback(),
            "a fresh project must not listen publicly"
        );
        config.validate().expect("defaults must be valid");
    }

    #[test]
    fn parses_a_full_toml_document() {
        let text = r#"
            [server]
            host = "0.0.0.0"
            port = 9000

            [database]
            path = "data/app.db"

            [log]
            filter = "debug"
            json = true
        "#;
        let config = Config::from_toml(text, Path::new("forgedb.toml")).expect("valid toml");
        assert_eq!(config.server.port, 9000);
        assert_eq!(config.database.path, PathBuf::from("data/app.db"));
        assert!(config.log.json);
        // Unset keys fall back to defaults rather than failing.
        assert_eq!(
            config.server.max_body_bytes,
            ServerConfig::default().max_body_bytes
        );
    }

    #[test]
    fn rejects_unknown_toml_keys() {
        let text = "[server]\nporr = 9000\n";
        let err = Config::from_toml(text, Path::new("forgedb.toml")).unwrap_err();
        assert!(matches!(err, Error::ConfigParse { .. }), "got {err:?}");
    }

    #[test]
    fn environment_overrides_the_file() {
        let mut config = Config::default();
        config.server.port = 1111;
        config
            .apply_env(env(&[
                ("FORGEDB_SERVER_PORT", "2222"),
                ("FORGEDB_LOG_JSON", "yes"),
            ]))
            .expect("overrides apply");
        assert_eq!(config.server.port, 2222);
        assert!(config.log.json);
    }

    #[test]
    fn rejects_malformed_environment_values() {
        let mut config = Config::default();
        let err = config
            .apply_env(env(&[("FORGEDB_SERVER_PORT", "70000")]))
            .unwrap_err();
        match err {
            Error::ConfigValue { key, .. } => assert_eq!(key, "server.port"),
            other => panic!("expected ConfigValue, got {other:?}"),
        }
    }

    #[test]
    fn config_value_error_does_not_leak_the_value() {
        let err = Error::config_value("auth.jwt_secret", "expected 32 bytes");
        let rendered = err.to_string();
        assert!(!rendered.contains("hunter2"));
        assert!(rendered.contains("auth.jwt_secret"));
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let missing = Path::new("definitely-not-a-real-forgedb-config.toml");
        let config = Config::load(missing).expect("missing file is not an error");
        assert_eq!(config.server.port, ServerConfig::default().port);
    }

    #[test]
    fn validate_rejects_zero_readers() {
        let mut config = Config::default();
        config.database.max_readers = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn database_env_overrides_apply() {
        let mut config = Config::default();
        config
            .apply_env(env(&[
                ("FORGEDB_DATABASE_PATH", "data/app.db"),
                ("FORGEDB_DATABASE_MAX_READERS", "16"),
                ("FORGEDB_DATABASE_BUSY_TIMEOUT_MS", "250"),
            ]))
            .expect("overrides apply");
        assert_eq!(config.database.path, PathBuf::from("data/app.db"));
        assert_eq!(config.database.max_readers, 16);
        assert_eq!(config.database.busy_timeout_ms, 250);
    }

    #[test]
    fn validate_rejects_zero_port() {
        let mut config = Config::default();
        config.server.port = 0;
        assert!(config.validate().is_err());
    }
}
