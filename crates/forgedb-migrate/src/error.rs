//! Migration errors.

/// Convenience alias.
pub type Result<T, E = MigrateError> = std::result::Result<T, E>;

/// Something that stopped a migration.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MigrateError {
    /// The source database could not be read.
    #[error("the source database could not be read")]
    Source(#[from] forgedb_db::DbError),

    /// The target database refused a statement, or could not be reached.
    ///
    /// The connection string is never part of this message. It carries a
    /// password, and an error is the most likely thing to end up in a log.
    #[error("the target database reported: {0}")]
    Target(String),

    /// The source holds objects the migration will not carry across.
    #[error(
        "{count} object(s) in the source cannot be migrated; \
         see the report, or re-run allowing them to be left behind"
    )]
    Unsupported {
        /// How many were found.
        count: usize,
    },

    /// The target already holds a table the migration would create.
    #[error("the target already has a table named `{name}`")]
    TargetNotEmpty {
        /// The table that is in the way.
        name: String,
    },

    /// A table named in the request is not in the source.
    #[error("the source has no table named `{name}`")]
    UnknownTable {
        /// The name that was asked for.
        name: String,
    },

    /// The data that arrived is not the data that left.
    #[error("{table}: {detail}")]
    Verification {
        /// Which table failed.
        table: String,
        /// What did not match.
        detail: String,
    },
}

impl From<tokio_postgres::Error> for MigrateError {
    fn from(source: tokio_postgres::Error) -> Self {
        // `tokio_postgres::Error`'s own Display is terse — "db error" — and
        // puts the useful part in the source. Walk the chain so the operator
        // sees what PostgreSQL actually said.
        let mut text = source.to_string();
        let mut cause = std::error::Error::source(&source);
        while let Some(next) = cause {
            text.push_str(&format!(": {next}"));
            cause = next.source();
        }
        MigrateError::Target(text)
    }
}
