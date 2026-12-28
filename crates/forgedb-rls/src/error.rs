//! Policy errors.

/// Convenience alias.
pub type Result<T, E = PolicyError> = std::result::Result<T, E>;

/// A policy that could not be read or understood.
///
/// Every variant denies the request it arose from. A policy ForgeDB cannot
/// parse is never treated as absent — that would turn a typo into open access.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PolicyError {
    /// The policy expression could not be parsed.
    #[error("policy `{policy}` on `{table}` is not valid: {reason}")]
    Malformed {
        /// Policy name.
        policy: String,
        /// Table it applies to.
        table: String,
        /// What was wrong.
        reason: String,
    },

    /// The policy names a column the table does not have.
    #[error("policy `{policy}` on `{table}` references unknown column `{column}`")]
    UnknownColumn {
        /// Policy name.
        policy: String,
        /// Table it applies to.
        table: String,
        /// The column it referenced.
        column: String,
    },

    /// The policy tables could not be read.
    ///
    /// Carries the rendered database error rather than the error itself: a
    /// policy failure is reported to operators, and the database error type
    /// is not part of this crate's public surface.
    #[error("policies could not be read: {0}")]
    Store(String),

    /// The stored command name is not one ForgeDB understands.
    #[error("policy `{policy}` on `{table}` has unknown command `{command}`")]
    UnknownCommand {
        /// Policy name.
        policy: String,
        /// Table it applies to.
        table: String,
        /// The command as stored.
        command: String,
    },
}

impl From<forgedb_db::DbError> for PolicyError {
    fn from(source: forgedb_db::DbError) -> Self {
        PolicyError::Store(source.to_string())
    }
}
