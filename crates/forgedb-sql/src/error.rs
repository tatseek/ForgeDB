//! Errors raised while parsing a query or mapping a value.
//!
//! Each variant names what the caller got wrong and, where possible, what to do
//! instead. Values supplied by the caller may be echoed — they already know
//! them — but nothing from the host, the driver or another caller ever appears.

/// Convenience alias.
pub type Result<T, E = QueryError> = std::result::Result<T, E>;

/// A request that could not be turned into a query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
    /// A query parameter does not follow `column=operator.value`.
    #[error("`{parameter}` is not a valid filter")]
    MalformedFilter {
        /// The offending parameter name.
        parameter: String,
        /// Why it was rejected.
        reason: String,
    },

    /// The operator is not one ForgeDB supports.
    #[error("unknown operator `{operator}`")]
    UnknownOperator {
        /// The operator as written.
        operator: String,
    },

    /// A named column is not part of the table.
    #[error("table `{table}` has no column `{column}`")]
    UnknownColumn {
        /// Table that was queried.
        table: String,
        /// Column that was requested.
        column: String,
    },

    /// `limit` or `offset` was not a non-negative integer.
    #[error("`{parameter}` must be a non-negative whole number")]
    InvalidBound {
        /// `limit` or `offset`.
        parameter: String,
    },

    /// `limit` exceeded the configured maximum.
    #[error("`limit` may not exceed {maximum}")]
    LimitTooLarge {
        /// The largest accepted limit.
        maximum: usize,
    },

    /// An `order` term could not be read.
    #[error("`{term}` is not a valid ordering")]
    InvalidOrdering {
        /// The offending term.
        term: String,
    },

    /// `is.` was given something other than its accepted keywords.
    #[error("`is.` accepts only null, not.null, true or false; got `{value}`")]
    InvalidIsOperand {
        /// What was supplied.
        value: String,
    },

    /// An `in.(...)` list was malformed.
    #[error("`in.` expects a parenthesised list, for example in.(a,b,c)")]
    InvalidInList,

    /// An `and=`/`or=` group could not be read.
    #[error("`{parameter}` is not a valid group: {reason}")]
    InvalidGroup {
        /// The group parameter, or the member that was rejected.
        parameter: String,
        /// Why it was rejected.
        reason: String,
    },

    /// Groups nested more deeply than the parser accepts.
    ///
    /// Depth is capped because the parser recurses on caller-supplied text;
    /// see `parse::MAX_DEPTH`.
    #[error("filters may not nest more than {maximum} levels deep")]
    FilterTooDeep {
        /// The deepest nesting accepted.
        maximum: usize,
    },

    /// A value did not fit the column's declared type.
    #[error("column `{column}` expects {expected}: {reason}")]
    TypeMismatch {
        /// Column being written or compared.
        column: String,
        /// The logical type the column declares.
        expected: String,
        /// Why the value was rejected.
        reason: String,
    },

    /// The column declares a type ForgeDB does not map.
    #[error("column `{column}` declares type `{declared}`, which ForgeDB does not support")]
    UnsupportedType {
        /// The offending column.
        column: String,
        /// The declared type, verbatim.
        declared: String,
    },

    /// No row may be touched by this request.
    ///
    /// Raised when row-level security denies the request outright, or when the
    /// policy cannot match any row. The message is deliberately uniform: it must
    /// not reveal whether a matching row exists.
    #[error("no permission for this operation on this table")]
    AccessDenied,

    /// A mutation arrived with no filter.
    ///
    /// Deliberately refused rather than applied to every row; see
    /// `docs/DECISIONS.md` ADR-0008.
    #[error("{verb} requires at least one filter")]
    UnfilteredMutation {
        /// `UPDATE` or `DELETE`, for the message.
        verb: &'static str,
    },
}
