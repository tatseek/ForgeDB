//! Access tokens, and the keys that sign and verify them.

use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

use crate::error::{AuthError, Result};

/// The one algorithm ForgeDB accepts.
///
/// Pinned on both sides. A token whose header names anything else — `none`
/// above all — fails verification before its signature is examined.
const ALGORITHM: Algorithm = Algorithm::HS256;

/// Environment variable holding the access-token signing key.
pub const JWT_SECRET_ENV: &str = "FORGEDB_JWT_SECRET";

/// Environment variable holding the service-role key.
pub const SERVICE_ROLE_ENV: &str = "FORGEDB_SERVICE_ROLE_KEY";

/// Shortest accepted signing key, in bytes.
const MIN_SECRET_BYTES: usize = 32;

/// What an access token asserts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// The user's id.
    pub sub: String,
    /// Always `authenticated`. Present so a token reads like Supabase's.
    pub role: String,
    /// Who issued it.
    pub iss: String,
    /// When it was issued, in seconds since the Unix epoch.
    pub iat: u64,
    /// When it expires, in seconds since the Unix epoch.
    pub exp: u64,
    /// A unique id for this token, so one can be traced through logs.
    pub jti: String,
}

/// Signs and verifies access tokens.
///
/// Holds key material, so it deliberately has no `Debug` that could print it;
/// the manual implementation below shows nothing but the type name.
pub struct TokenSigner {
    encoding: EncodingKey,
    decoding: DecodingKey,
    issuer: String,
    ttl_seconds: u64,
}

impl std::fmt::Debug for TokenSigner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // No key material, by construction: a signer that could be printed
        // would eventually be printed.
        formatter
            .debug_struct("TokenSigner")
            .field("issuer", &self.issuer)
            .field("ttl_seconds", &self.ttl_seconds)
            .finish_non_exhaustive()
    }
}

impl TokenSigner {
    /// Builds a signer from raw key bytes.
    pub fn new(secret: &[u8], issuer: impl Into<String>, ttl_seconds: u64) -> Result<Self> {
        if secret.len() < MIN_SECRET_BYTES {
            return Err(AuthError::unavailable(format!(
                "{JWT_SECRET_ENV} must be at least {MIN_SECRET_BYTES} bytes"
            )));
        }
        Ok(Self {
            encoding: EncodingKey::from_secret(secret).map_err(|error| {
                AuthError::unavailable(format!("signing key rejected: {error}"))
            })?,
            decoding: DecodingKey::from_secret(secret).map_err(|error| {
                AuthError::unavailable(format!("verifying key rejected: {error}"))
            })?,
            issuer: issuer.into(),
            ttl_seconds,
        })
    }

    /// Builds a signer from the environment, or from a fresh random key.
    ///
    /// An unset secret is not an error: a first run should work. It is loud,
    /// though, because every restart then invalidates every token, and two
    /// processes would not accept each other's.
    pub fn from_env<F>(lookup: F, issuer: impl Into<String>, ttl_seconds: u64) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        match lookup(JWT_SECRET_ENV) {
            Some(secret) => Self::new(secret.as_bytes(), issuer, ttl_seconds),
            None => {
                tracing::warn!(
                    "{JWT_SECRET_ENV} is not set: signing access tokens with an ephemeral key. \
                     Every restart will sign users out, and a second process will reject this \
                     one's tokens. Set it before running more than a local experiment."
                );
                Self::new(crate::ids::opaque_secret().as_bytes(), issuer, ttl_seconds)
            }
        }
    }

    /// How long a token issued now will last, in seconds.
    pub fn ttl_seconds(&self) -> u64 {
        self.ttl_seconds
    }

    /// Issues an access token for `user_id`.
    ///
    /// Returns the token and the instant it expires, as Unix seconds.
    pub fn issue(&self, user_id: &str) -> Result<(String, u64)> {
        let now = unix_now();
        let expires_at = now.saturating_add(self.ttl_seconds);
        let claims = Claims {
            sub: user_id.to_owned(),
            role: "authenticated".to_owned(),
            iss: self.issuer.clone(),
            iat: now,
            exp: expires_at,
            jti: crate::ids::uuid_v4(),
        };
        let token = jsonwebtoken::encode(&Header::new(ALGORITHM), &claims, &self.encoding)
            .map_err(|error| AuthError::unavailable(format!("could not sign a token: {error}")))?;
        Ok((token, expires_at))
    }

    /// Verifies `token` and returns what it asserts.
    ///
    /// Every failure is [`AuthError::InvalidToken`]: the reason is logged at
    /// debug, never returned, so a caller cannot learn whether a token was
    /// expired, forged or simply nonsense.
    pub fn verify(&self, token: &str) -> Result<Claims> {
        let mut validation = Validation::new(ALGORITHM);
        validation.algorithms = vec![ALGORITHM];
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.validate_exp = true;
        // The library's default leeway is 60 seconds, which would quietly add a
        // minute to every token's life. A configured lifetime should mean what
        // it says, and ForgeDB has no clock skew to absorb: it verifies tokens
        // it issued itself.
        validation.leeway = 0;
        validation.required_spec_claims = ["sub", "exp", "iss"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        match jsonwebtoken::decode::<Claims>(token, &self.decoding, &validation) {
            Ok(data) => {
                if data.claims.role != "authenticated" {
                    tracing::debug!("rejecting a token whose role claim is not `authenticated`");
                    return Err(AuthError::InvalidToken);
                }
                Ok(data.claims)
            }
            Err(error) => {
                tracing::debug!(reason = %error, "rejecting an access token");
                Err(AuthError::InvalidToken)
            }
        }
    }
}

/// The service-role credential, if one is configured.
///
/// A separate opaque secret rather than a JWT with an elevated role claim.
/// The difference is deliberate: there is no path by which signing-key
/// knowledge, or a mistake in claim handling, turns a user token into an
/// unrestricted one. See docs/DECISIONS.md ADR-0012.
pub struct ServiceRoleKey {
    expected: Option<String>,
}

impl std::fmt::Debug for ServiceRoleKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServiceRoleKey")
            .field("configured", &self.expected.is_some())
            .finish()
    }
}

impl ServiceRoleKey {
    /// Reads the key from the environment.
    ///
    /// Unset means the service role is unavailable, and every presented key is
    /// refused. That is the fail-closed direction: a deployment that forgot to
    /// set it has no bypass at all, rather than one anybody can use.
    pub fn from_env<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let expected = lookup(SERVICE_ROLE_ENV).filter(|key| !key.is_empty());
        if expected.is_none() {
            tracing::info!(
                "{SERVICE_ROLE_ENV} is not set: service-role access is disabled for this process"
            );
        }
        Self { expected }
    }

    /// Whether the service role can be used at all.
    pub fn is_configured(&self) -> bool {
        self.expected.is_some()
    }

    /// Whether `presented` is the configured key.
    ///
    /// Constant-time in the contents, so a near-miss takes the same time as a
    /// wrong first byte. Length is compared first and does leak, which is
    /// unavoidable and harmless for a key of fixed length.
    pub fn matches(&self, presented: &str) -> bool {
        let Some(expected) = self.expected.as_deref() else {
            return false;
        };
        if expected.len() != presented.len() {
            return false;
        }
        expected.as_bytes().ct_eq(presented.as_bytes()).into()
    }
}

/// Seconds since the Unix epoch.
///
/// A clock before 1970 would mean the host is badly misconfigured; treating it
/// as the epoch makes every token already expired, which fails closed.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
