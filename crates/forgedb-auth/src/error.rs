//! Authentication errors.
//!
//! The variants are chosen for what they are safe to tell a caller, not for
//! what went wrong internally. A wrong password and an unknown address produce
//! the same [`AuthError::InvalidCredentials`]; an expired, forged, revoked or
//! malformed token all produce the same [`AuthError::InvalidToken`]. Detail
//! that would help an attacker is logged, never returned.

/// Convenience alias.
pub type Result<T, E = AuthError> = std::result::Result<T, E>;

/// Something an authentication request could not do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AuthError {
    /// The address or the password was wrong. Deliberately not distinguished.
    #[error("invalid email or password")]
    InvalidCredentials,

    /// Signup is switched off for this deployment.
    #[error("signup is disabled")]
    SignupDisabled,

    /// An account already exists for this address.
    ///
    /// This does tell an unauthenticated caller that an address is registered.
    /// The alternative — a silent success — leaves a legitimate new user with
    /// no session and no explanation. ForgeDB accepts the narrower leak and
    /// bounds it with rate limiting; see docs/SECURITY.md.
    #[error("an account already exists for this email address")]
    UserExists,

    /// The address is not usable.
    #[error("email address is not valid: {reason}")]
    InvalidEmail {
        /// What was wrong with it.
        reason: String,
    },

    /// The password does not meet the configured policy.
    #[error("password is not acceptable: {reason}")]
    WeakPassword {
        /// What was wrong with it.
        reason: String,
    },

    /// The access token was absent, malformed, expired, or not ours.
    #[error("the access token is missing or not valid")]
    InvalidToken,

    /// The refresh token was unknown, expired, or already used.
    #[error("the refresh token is missing or not valid")]
    InvalidRefreshToken,

    /// The request carried no credentials but needs them.
    #[error("authentication is required")]
    NotAuthenticated,

    /// A database or cryptographic failure. The detail is for logs.
    #[error("authentication is unavailable")]
    Unavailable {
        /// What failed, for logging. Never returned to a caller.
        detail: String,
    },
}

impl AuthError {
    /// Builds an [`AuthError::Unavailable`] from anything printable.
    pub fn unavailable(detail: impl std::fmt::Display) -> Self {
        Self::Unavailable {
            detail: detail.to_string(),
        }
    }
}

impl From<forgedb_db::DbError> for AuthError {
    fn from(source: forgedb_db::DbError) -> Self {
        Self::unavailable(source)
    }
}
