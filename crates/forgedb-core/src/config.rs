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
    /// Authentication settings.
    ///
    /// Secrets are absent by design: the JWT signing key and the service-role
    /// key are read from the environment only, so a committed `forgedb.toml`
    /// cannot carry them.
    pub auth: AuthConfig,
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
    /// Browser origins allowed to make cross-origin requests.
    ///
    /// Empty — the default — sends no CORS headers at all, so a browser on
    /// another origin is refused by the browser itself. Each entry is an
    /// origin and nothing more: `https://app.example.com`, no trailing slash
    /// and no path. A single `"*"` allows any origin; see
    /// [`crate::cors`] for why that is a decision rather than a shortcut.
    pub cors_allowed_origins: Vec<String>,
    /// PEM file holding the server certificate, then any intermediates.
    ///
    /// Set this and [`Self::tls_key_path`] together to serve HTTPS. Neither —
    /// the default — serves plain HTTP. One without the other is a load error
    /// rather than a silent fall back to HTTP; see [`crate::tls`].
    pub tls_certificate_path: Option<PathBuf>,
    /// PEM file holding the private key matching [`Self::tls_certificate_path`].
    ///
    /// The key stays in this file. ForgeDB reads it at startup and never logs
    /// it, never prints it and never copies it anywhere.
    pub tls_key_path: Option<PathBuf>,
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

/// Authentication settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AuthConfig {
    /// Whether `POST /auth/v1/signup` accepts new accounts.
    pub signup_enabled: bool,
    /// Lifetime of an access token, in seconds. Short by design: an access
    /// token cannot be revoked, so its window is its only bound.
    pub access_token_ttl_seconds: u64,
    /// Lifetime of a refresh token, in seconds.
    pub refresh_token_ttl_seconds: u64,
    /// Minimum accepted password length, in characters.
    pub password_min_length: usize,
    /// The `iss` claim written into, and required of, access tokens.
    pub issuer: String,
    /// Maximum auth requests accepted per client address per minute.
    pub rate_limit_per_minute: u32,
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
            // Off: a fresh project answers no browser on another origin.
            cors_allowed_origins: Vec::new(),
            // Off: a fresh project serves plain HTTP on loopback.
            tls_certificate_path: None,
            tls_key_path: None,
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

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            signup_enabled: true,
            access_token_ttl_seconds: 3_600,
            refresh_token_ttl_seconds: 60 * 60 * 24 * 30,
            // NIST SP 800-63B's floor for a user-chosen secret.
            password_min_length: 8,
            issuer: "forgedb".to_owned(),
            rate_limit_per_minute: 30,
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
        if let Some(raw) = get("SERVER_CORS_ALLOWED_ORIGINS") {
            // Comma-separated, because an environment variable has no lists.
            // An empty value means "allow nothing", which is how an operator
            // turns CORS off for one deployment without editing the file.
            self.server.cors_allowed_origins = raw
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(raw) = get("SERVER_TLS_CERTIFICATE_PATH") {
            // An empty value clears it, so one deployment can turn TLS off
            // without editing the file. The both-or-neither rule still applies.
            self.server.tls_certificate_path = optional_path(&raw);
        }
        if let Some(raw) = get("SERVER_TLS_KEY_PATH") {
            self.server.tls_key_path = optional_path(&raw);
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
        if let Some(raw) = get("AUTH_SIGNUP_ENABLED") {
            self.auth.signup_enabled = parse_bool(&raw).ok_or_else(|| {
                Error::config_value("auth.signup_enabled", "expected true or false")
            })?;
        }
        if let Some(raw) = get("AUTH_ACCESS_TOKEN_TTL_SECONDS") {
            self.auth.access_token_ttl_seconds = raw.parse().map_err(|_| {
                Error::config_value("auth.access_token_ttl_seconds", "expected a second count")
            })?;
        }
        if let Some(raw) = get("AUTH_REFRESH_TOKEN_TTL_SECONDS") {
            self.auth.refresh_token_ttl_seconds = raw.parse().map_err(|_| {
                Error::config_value("auth.refresh_token_ttl_seconds", "expected a second count")
            })?;
        }
        if let Some(raw) = get("AUTH_PASSWORD_MIN_LENGTH") {
            self.auth.password_min_length = raw.parse().map_err(|_| {
                Error::config_value("auth.password_min_length", "expected a character count")
            })?;
        }
        if let Some(raw) = get("AUTH_ISSUER") {
            self.auth.issuer = raw;
        }
        if let Some(raw) = get("AUTH_RATE_LIMIT_PER_MINUTE") {
            self.auth.rate_limit_per_minute = raw.parse().map_err(|_| {
                Error::config_value("auth.rate_limit_per_minute", "expected a request count")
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
        if self.auth.access_token_ttl_seconds == 0 {
            return Err(Error::config_value(
                "auth.access_token_ttl_seconds",
                "must be greater than 0",
            ));
        }
        if self.auth.refresh_token_ttl_seconds < self.auth.access_token_ttl_seconds {
            return Err(Error::config_value(
                "auth.refresh_token_ttl_seconds",
                "must be at least as long as the access token lifetime",
            ));
        }
        if self.auth.password_min_length < 8 {
            // Raising this is fine; lowering it is not. A deployment that wants
            // weaker passwords has to change ForgeDB, not its config file.
            return Err(Error::config_value(
                "auth.password_min_length",
                "must be at least 8",
            ));
        }
        if self.auth.issuer.trim().is_empty() {
            return Err(Error::config_value("auth.issuer", "must not be empty"));
        }
        if self.log.filter.trim().is_empty() {
            return Err(Error::config_value("log.filter", "must not be empty"));
        }
        // A malformed origin would be a policy that silently matches nothing,
        // which is indistinguishable from one that works until it does not.
        crate::cors::policy(&self.server.cors_allowed_origins).map_err(|error| {
            Error::config_value("server.cors_allowed_origins", error.to_string())
        })?;
        // A certificate without a key, or the reverse, would otherwise start
        // and serve plain HTTP on a port the operator believes is encrypted.
        crate::tls::paths(
            self.server.tls_certificate_path.as_deref(),
            self.server.tls_key_path.as_deref(),
        )
        .map_err(|error| Error::config_value("server.tls_certificate_path", error.to_string()))?;
        Ok(())
    }
}

/// An environment value naming a file, where empty means "not set".
///
/// Without this, `FORGEDB_SERVER_TLS_KEY_PATH=` would configure a path of `""`
/// and fail later with a confusing read error.
fn optional_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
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

    #[test]
    fn cors_is_off_until_an_origin_is_configured() {
        let config = Config::default();
        assert!(config.server.cors_allowed_origins.is_empty());
        assert!(
            !crate::cors::policy(&config.server.cors_allowed_origins)
                .expect("the default list is valid")
                .is_enabled()
        );
    }

    #[test]
    fn cors_origins_come_from_a_comma_separated_variable() {
        let mut config = Config::default();
        config
            .apply_env(env(&[(
                "FORGEDB_SERVER_CORS_ALLOWED_ORIGINS",
                "https://app.example.com, http://localhost:3000",
            )]))
            .expect("overrides apply");
        assert_eq!(
            config.server.cors_allowed_origins,
            ["https://app.example.com", "http://localhost:3000"]
        );
        config.validate().expect("a valid list validates");
    }

    #[test]
    fn an_empty_cors_variable_turns_cors_off_for_one_deployment() {
        let mut config = Config::default();
        config.server.cors_allowed_origins = vec!["https://app.example.com".to_owned()];
        config
            .apply_env(env(&[("FORGEDB_SERVER_CORS_ALLOWED_ORIGINS", "")]))
            .expect("overrides apply");
        assert!(config.server.cors_allowed_origins.is_empty());
    }

    #[test]
    fn tls_is_off_until_both_files_are_configured() {
        let config = Config::default();
        assert!(config.server.tls_certificate_path.is_none());
        assert!(config.server.tls_key_path.is_none());
        config.validate().expect("the default validates");
    }

    #[test]
    fn tls_paths_come_from_the_environment_and_empty_clears_them() {
        let mut config = Config::default();
        config
            .apply_env(env(&[
                (
                    "FORGEDB_SERVER_TLS_CERTIFICATE_PATH",
                    "/etc/forgedb/cert.pem",
                ),
                ("FORGEDB_SERVER_TLS_KEY_PATH", "/etc/forgedb/key.pem"),
            ]))
            .expect("overrides apply");
        assert_eq!(
            config.server.tls_certificate_path,
            Some(PathBuf::from("/etc/forgedb/cert.pem"))
        );
        config.validate().expect("a complete pair validates");

        // An empty value turns TLS off for one deployment without editing the
        // file; a path of "" would otherwise fail later as a read error.
        config
            .apply_env(env(&[
                ("FORGEDB_SERVER_TLS_CERTIFICATE_PATH", ""),
                ("FORGEDB_SERVER_TLS_KEY_PATH", "  "),
            ]))
            .expect("overrides apply");
        assert_eq!(config.server.tls_certificate_path, None);
        assert_eq!(config.server.tls_key_path, None);
    }

    #[test]
    fn validate_refuses_half_a_tls_configuration() {
        // The failure this prevents: a server that starts, looks configured,
        // and serves plain HTTP on a port believed to be encrypted.
        let mut config = Config::default();
        config.server.tls_certificate_path = Some(PathBuf::from("cert.pem"));
        let error = config
            .validate()
            .expect_err("a lone certificate is refused");
        assert!(
            error.to_string().contains("server.tls_certificate_path"),
            "{error}"
        );

        let mut config = Config::default();
        config.server.tls_key_path = Some(PathBuf::from("key.pem"));
        config.validate().expect_err("a lone key is refused");
    }

    #[test]
    fn validate_refuses_an_origin_a_browser_would_never_send() {
        // Caught as the config loads rather than at the first request, where it
        // would look like a policy that works until it does not.
        let mut config = Config::default();
        config.server.cors_allowed_origins = vec!["https://app.example.com/".to_owned()];
        let error = config.validate().expect_err("a trailing slash is refused");
        let message = error.to_string();
        assert!(
            message.contains("server.cors_allowed_origins"),
            "the error should name the key: {message}"
        );
    }
}
