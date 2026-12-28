//! Database error types.
//!
//! Driver errors are translated at this boundary so that callers can react to
//! *categories* — a constraint violation, a locked database — without matching
//! on `rusqlite` types or, worse, on message strings.

use std::path::PathBuf;

/// Convenience alias for database operations.
pub type Result<T, E = DbError> = std::result::Result<T, E>;

/// Errors produced by the database layer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DbError {
    /// The database file could not be opened or configured.
    #[error("could not open database at `{path}`")]
    Open {
        /// The database file path.
        path: PathBuf,
        /// Underlying driver failure.
        #[source]
        source: rusqlite::Error,
    },

    /// A statement violated a constraint: unique, foreign key, not null, check.
    ///
    /// Separated from [`DbError::Query`] because callers map it to a different
    /// HTTP status, and because the distinction must not depend on parsing a
    /// driver message.
    #[error("constraint violated: {message}")]
    Constraint {
        /// The driver's description of the violated constraint.
        message: String,
    },

    /// A transaction asked to be rolled back.
    ///
    /// Not a database failure: the work ran, the caller looked at the result,
    /// and decided it must not stand. Row-level security's `WITH CHECK` uses
    /// this to undo a write whose resulting row a policy refuses.
    #[error("the transaction was rolled back: {reason}")]
    Aborted {
        /// Why the caller rolled it back.
        reason: String,
    },

    /// The database stayed locked for longer than the configured busy timeout.
    #[error("database is locked; another process held the write lock")]
    Busy,

    /// A statement failed to prepare or execute.
    #[error("query failed")]
    Query(#[source] rusqlite::Error),

    /// A stored value could not be represented in the neutral [`Value`] type.
    ///
    /// [`Value`]: crate::Value
    #[error("column `{column}` holds an unsupported value: {reason}")]
    Conversion {
        /// Name of the offending column.
        column: String,
        /// Why the value could not be converted.
        reason: String,
    },

    /// A requested column does not exist in the result set.
    #[error("no column named `{0}` in this result")]
    NoSuchColumn(String),

    /// A migration could not be read, parsed or applied.
    #[error("migration `{name}` failed: {reason}")]
    Migration {
        /// Migration file name or logical name.
        name: String,
        /// What went wrong.
        reason: String,
    },

    /// An applied migration no longer matches the file it was applied from.
    ///
    /// Treated as an error rather than a warning: silently tolerating drift
    /// means the schema in the file no longer describes the schema on disk.
    #[error(
        "migration {version} (`{name}`) has changed since it was applied; \
         applied migrations are immutable"
    )]
    MigrationDrift {
        /// Version number of the drifted migration.
        version: i64,
        /// Name recorded when it was applied.
        name: String,
    },

    /// The database has been shut down and will accept no further work.
    #[error("database is closed")]
    Closed,

    /// A blocking database task panicked or was cancelled.
    #[error("database task did not complete")]
    TaskFailed,
}

impl DbError {
    /// Translates a driver error into a ForgeDB category.
    ///
    /// Classification uses the driver's structured error codes, never message
    /// text, so a driver upgrade cannot silently reclassify failures.
    pub(crate) fn from_driver(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        use rusqlite::ffi::Error as FfiError;

        match &error {
            rusqlite::Error::SqliteFailure(FfiError { code, .. }, message) => match code {
                ErrorCode::ConstraintViolation => DbError::Constraint {
                    message: message
                        .clone()
                        .unwrap_or_else(|| "constraint violated".to_owned()),
                },
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => DbError::Busy,
                _ => DbError::Query(error),
            },
            _ => DbError::Query(error),
        }
    }

    /// Whether the failure is a constraint violation.
    pub fn is_constraint(&self) -> bool {
        matches!(self, DbError::Constraint { .. })
    }

    /// Whether the failure was caused by write-lock contention.
    pub fn is_busy(&self) -> bool {
        matches!(self, DbError::Busy)
    }
}
