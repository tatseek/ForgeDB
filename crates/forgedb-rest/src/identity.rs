//! Turning request headers into a verified [`Identity`].
//!
//! This is the only place in the HTTP layer that decides who a caller is. It
//! has exactly three outcomes: the service role, an authenticated user, or an
//! anonymous caller. A credential that is present but wrong is an error, never
//! a quiet fall back to anonymous — otherwise a typo in a token would silently
//! downgrade a request instead of failing it.

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use forgedb_auth::AuthService;
use forgedb_rls::Identity;

use crate::error::ApiError;

/// The header Supabase clients send their project key in.
const API_KEY_HEADER: &str = "apikey";

/// Resolves the caller behind `headers`.
pub fn resolve(auth: &AuthService, headers: &HeaderMap) -> Result<Identity, ApiError> {
    // The service-role key may arrive in either header, because clients in the
    // wild send it both ways. It is compared first and in constant time.
    for presented in [api_key(headers), bearer(headers)].into_iter().flatten() {
        if auth.service_role().matches(presented) {
            return Ok(Identity::service_role());
        }
    }

    let Some(token) = bearer(headers) else {
        return Ok(Identity::anonymous());
    };

    match auth.signer().verify(token) {
        Ok(claims) => Ok(Identity::authenticated(claims.sub)),
        // Presented and rejected. Answering 401 here is what keeps an expired
        // token from being read as "no token".
        Err(_) => Err(ApiError::invalid_token()),
    }
}

/// The value of `Authorization: Bearer ...`, if present and well-formed.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// The value of the `apikey` header, if present.
fn api_key(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(API_KEY_HEADER)?.to_str().ok()?;
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}
