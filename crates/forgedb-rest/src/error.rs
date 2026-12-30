//! The HTTP error contract.
//!
//! The JSON error body is a public contract, documented in `docs/API_SPEC.md`.
//! It follows PostgREST's `{code, message, details, hint}` shape so that client
//! error handling written against PostgREST keeps working.
//!
//! Two rules govern everything here:
//!
//! 1. A message describes what the caller did wrong and what to do instead.
//! 2. A message never contains a value the caller did not already send, never
//!    a driver message verbatim, and never a file path.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use forgedb_auth::AuthError;
use forgedb_db::DbError;
use forgedb_sql::QueryError;
use serde::{Deserialize, Serialize};

/// The JSON body returned for every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// A stable, machine-readable identifier, e.g. `undefined_table`.
    pub code: String,
    /// A human-readable description of the failure.
    pub message: String,
    /// Extra context, when there is any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// A suggested next step, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// An error that can be rendered as an HTTP response.
#[derive(Debug, Clone)]
pub struct ApiError {
    status: StatusCode,
    body: ErrorBody,
}

impl ApiError {
    /// Builds an error with a status, code and message.
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: ErrorBody {
                code: code.to_owned(),
                message: message.into(),
                details: None,
                hint: None,
            },
        }
    }

    /// Attaches a hint describing what the caller should do instead.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.body.hint = Some(hint.into());
        self
    }

    /// Attaches extra context.
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.body.details = Some(details.into());
        self
    }

    /// The status this error renders as.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// 404: the named table is not in the schema.
    ///
    /// The requested name is echoed back, which is safe because the caller
    /// supplied it. The set of tables that *do* exist is not disclosed.
    pub fn undefined_table(name: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "undefined_table",
            format!("no table named `{name}`"),
        )
        .with_hint("check the table name, or apply the migration that creates it")
    }

    /// 400: a column in the request is not in the table.
    pub fn undefined_column(table: &str, column: &str) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "undefined_column",
            format!("table `{table}` has no column `{column}`"),
        )
        .with_hint("remove the field, or add it to the table in a migration")
    }

    /// 400: the request body is not shaped the way the endpoint requires.
    pub fn invalid_body(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_body", message)
    }

    /// 401: a credential was presented and rejected.
    ///
    /// One message for every reason — expired, forged, revoked, truncated — so
    /// that a caller holding a bad token learns nothing about which.
    pub fn invalid_token() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "the access token is missing or not valid",
        )
        .with_hint("sign in again, or send no Authorization header to act anonymously")
    }

    /// 401: the route needs a credential and none was sent.
    pub fn not_authenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "not_authenticated",
            "authentication is required for this request",
        )
        .with_hint("send `Authorization: Bearer <access token>`")
    }

    /// 403: policy refuses this operation on this table.
    ///
    /// Uniform by design. A different answer for "no policy covers you" and
    /// "a policy covers you but matches no rows" would let a caller map out
    /// the policy set, so both arrive here identically.
    pub fn access_denied() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "insufficient_privilege",
            "no permission for this operation on this table",
        )
    }

    /// 429: too many attempts from this address.
    pub fn rate_limited() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "too many requests; slow down",
        )
    }

    /// 500: an unexpected internal failure.
    ///
    /// The cause is logged, never returned: internal detail is not a client
    /// concern and may describe the host.
    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "the request could not be completed",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

impl From<QueryError> for ApiError {
    /// Maps grammar and type failures to 400-series responses.
    ///
    /// Every one of these is something the caller can fix, so the message says
    /// what was wrong. The values echoed back are ones the caller supplied.
    fn from(error: QueryError) -> Self {
        let message = error.to_string();
        match error {
            QueryError::UnknownColumn { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "undefined_column", message)
                    .with_hint("check the column name against the table")
            }
            QueryError::UnknownOperator { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "undefined_operator", message).with_hint(
                    "supported: eq, neq, gt, gte, lt, lte, like, ilike, in, is, \
                         each optionally prefixed with not.",
                )
            }
            QueryError::InvalidGroup { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_group", message)
                    .with_hint("groups look like or=(status.eq.active,priority.gte.3)")
            }
            QueryError::FilterTooDeep { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "filter_too_deep", message)
                    .with_hint("flatten the query, or split it into more than one request")
            }
            QueryError::UnsupportedType { .. } => {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, "unsupported_type", message).with_hint(
                    "declare a supported type, or select only the columns ForgeDB can map",
                )
            }
            QueryError::TypeMismatch { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_value", message)
            }
            QueryError::UnfilteredMutation { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "unfiltered_mutation", message).with_hint(
                    "add a filter such as ?id=eq.1; ForgeDB refuses whole-table mutations",
                )
            }
            QueryError::AccessDenied => ApiError::access_denied(),
            QueryError::LimitTooLarge { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "limit_too_large", message)
            }
            _ => ApiError::new(StatusCode::BAD_REQUEST, "invalid_query", message),
        }
    }
}

impl From<DbError> for ApiError {
    /// Maps database failures to HTTP responses.
    ///
    /// Only categories the caller can act on are distinguished. Everything else
    /// becomes a 500 with the detail logged rather than returned, so that an
    /// internal message can never leak through this conversion by default.
    fn from(error: DbError) -> Self {
        match &error {
            DbError::Constraint { .. } => {
                // The driver's message names the constraint, not row values.
                ApiError::new(
                    StatusCode::CONFLICT,
                    "constraint_violation",
                    "the row violates a constraint on this table",
                )
                .with_hint("check unique, foreign key and not-null constraints")
            }
            // A `WITH CHECK` failure: the write ran, the resulting row was
            // refused by policy, and the transaction was rolled back.
            DbError::Aborted { .. } => ApiError::access_denied(),
            DbError::Busy => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_busy",
                "the database is locked by another writer",
            )
            .with_hint("retry shortly"),
            other => {
                tracing::error!(error = %other, "unhandled database error");
                ApiError::internal()
            }
        }
    }
}

impl From<AuthError> for ApiError {
    /// Maps authentication failures to HTTP responses.
    ///
    /// The variants were already chosen for what is safe to say, so this is a
    /// direct mapping. [`AuthError::Unavailable`] is the one exception: its
    /// detail is logged and replaced.
    fn from(error: AuthError) -> Self {
        let message = error.to_string();
        match error {
            AuthError::InvalidCredentials => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_credentials", message)
            }
            AuthError::SignupDisabled => {
                ApiError::new(StatusCode::FORBIDDEN, "signup_disabled", message)
            }
            AuthError::UserExists => {
                ApiError::new(StatusCode::CONFLICT, "user_already_exists", message)
            }
            AuthError::InvalidEmail { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_email", message)
            }
            AuthError::WeakPassword { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "weak_password", message)
            }
            AuthError::InvalidToken => ApiError::invalid_token(),
            AuthError::InvalidRefreshToken => {
                ApiError::new(StatusCode::UNAUTHORIZED, "invalid_refresh_token", message)
            }
            AuthError::NotAuthenticated => ApiError::not_authenticated(),
            AuthError::Unavailable { detail } => {
                tracing::error!(error = %detail, "authentication failed internally");
                ApiError::internal()
            }
            other => {
                tracing::error!(error = %other, "unhandled authentication error");
                ApiError::internal()
            }
        }
    }
}
