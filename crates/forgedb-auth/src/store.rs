//! Where accounts and sessions live.
//!
//! All three tables are prefixed `_forgedb_`, which the schema reader filters
//! out of the user-visible schema. The REST data API therefore cannot see them,
//! let alone select from them: password hashes are not one missing policy away
//! from being readable.

use forgedb_db::{Migration, Rows, Value};

/// Accounts.
pub const USERS_TABLE: &str = "_forgedb_users";

/// Refresh-token sessions.
pub const SESSIONS_TABLE: &str = "_forgedb_sessions";

/// Password-recovery tokens.
pub const RECOVERY_TABLE: &str = "_forgedb_recovery";

/// The internal migrations that create the auth tables.
///
/// Version numbers live in the internal ledger, which is separate from the
/// operator's, so these cannot collide with a project's own migrations.
pub fn internal_migrations() -> Vec<Migration> {
    vec![Migration {
        version: 2,
        name: "authentication".to_owned(),
        sql: format!(
            "CREATE TABLE IF NOT EXISTS {USERS_TABLE} (
    id            TEXT PRIMARY KEY,
    email         TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS {SESSIONS_TABLE} (
    id         TEXT    PRIMARY KEY,
    user_id    TEXT    NOT NULL REFERENCES {USERS_TABLE}(id) ON DELETE CASCADE,
    family_id  TEXT    NOT NULL,
    token_hash TEXT    NOT NULL UNIQUE,
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER
);

CREATE INDEX IF NOT EXISTS {SESSIONS_TABLE}_family
    ON {SESSIONS_TABLE} (family_id);
CREATE INDEX IF NOT EXISTS {SESSIONS_TABLE}_user
    ON {SESSIONS_TABLE} (user_id);

CREATE TABLE IF NOT EXISTS {RECOVERY_TABLE} (
    id         TEXT    PRIMARY KEY,
    user_id    TEXT    NOT NULL REFERENCES {USERS_TABLE}(id) ON DELETE CASCADE,
    token_hash TEXT    NOT NULL UNIQUE,
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER
);"
        ),
    }]
}

/// A registered account, as returned to its owner.
///
/// Carries no password hash. There is no constructor that could put one here,
/// so no handler can serialise one by accident.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct User {
    /// The account's id, and the value `auth.uid()` resolves to in a policy.
    pub id: String,
    /// The address, normalised to lowercase.
    pub email: String,
    /// When the account was created, as an ISO-8601 UTC timestamp.
    pub created_at: String,
}

/// An account row including its password hash, for verification only.
#[derive(Debug, Clone)]
pub(crate) struct Credentials {
    pub(crate) user: User,
    pub(crate) password_hash: String,
}

/// Reads a `TEXT` column, if present and textual.
pub(crate) fn text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

/// Reads an `INTEGER` column, if present and integral.
pub(crate) fn integer(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Integer(number)) => Some(*number),
        _ => None,
    }
}

/// Builds a [`User`] from `id, email, created_at`, in that order.
pub(crate) fn user_from_row(rows: &Rows) -> Option<User> {
    let row = rows.first()?;
    Some(User {
        id: text(row.at(0))?,
        email: text(row.at(1))?,
        created_at: text(row.at(2))?,
    })
}
