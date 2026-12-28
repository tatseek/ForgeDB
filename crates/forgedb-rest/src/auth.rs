//! The authentication routes.
//!
//! Shapes follow Supabase's GoTrue closely enough that its client libraries
//! work: `POST /auth/v1/signup`, `POST /auth/v1/token?grant_type=...`,
//! `POST /auth/v1/logout`, `GET /auth/v1/user`. The differences are documented
//! in `docs/COMPATIBILITY.md`.
//!
//! # What these handlers must never do
//!
//! Log a password, a refresh token or a recovery token; answer differently for
//! a known and an unknown address on sign-in or recovery; or let a failure
//! inside the service escape as anything but a generic message.

use std::net::SocketAddr;

use axum::Json;
use axum::extract::{ConnectInfo, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use forgedb_rls::Role;
use serde::Deserialize;
use serde_json::json;

use crate::error::ApiError;
use crate::identity;
use crate::state::AppState;

/// Credentials for signup and the password grant.
#[derive(Debug, Deserialize)]
pub struct CredentialsBody {
    /// The account's address.
    pub email: String,
    /// The account's password. Never logged, never echoed.
    pub password: String,
}

/// A refresh-token grant, or a logout.
#[derive(Debug, Deserialize)]
pub struct RefreshBody {
    /// The refresh token issued by a previous call.
    pub refresh_token: Option<String>,
}

/// The address to recover.
#[derive(Debug, Deserialize)]
pub struct RecoverBody {
    /// The account's address.
    pub email: String,
}

/// A recovery token and the password to set with it.
#[derive(Debug, Deserialize)]
pub struct ResetBody {
    /// The recovery token delivered to the account's owner.
    pub token: String,
    /// The new password.
    pub password: String,
}

/// `POST /auth/v1/signup`
pub async fn signup(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    body: Result<Json<CredentialsBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    limit(&state, client)?;
    let Json(body) = body.map_err(bad_body)?;
    let session = state.auth().signup(&body.email, &body.password).await?;
    Ok((StatusCode::OK, Json(session)).into_response())
}

/// `POST /auth/v1/token?grant_type=password|refresh_token`
pub async fn token(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    RawQuery(raw_query): RawQuery,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    limit(&state, client)?;
    let Json(body) = body.map_err(bad_body)?;

    let grant = grant_type(raw_query.as_deref())
        .or_else(|| {
            body.get("grant_type")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "password".to_owned());

    let session = match grant.as_str() {
        "password" => {
            let credentials: CredentialsBody = serde_json::from_value(body).map_err(|_| {
                ApiError::invalid_body("expected {\"email\": ..., \"password\": ...}")
            })?;
            state
                .auth()
                .sign_in(&credentials.email, &credentials.password)
                .await?
        }
        "refresh_token" => {
            let refresh: RefreshBody = serde_json::from_value(body)
                .map_err(|_| ApiError::invalid_body("expected {\"refresh_token\": ...}"))?;
            let token = refresh
                .refresh_token
                .ok_or_else(|| ApiError::invalid_body("expected {\"refresh_token\": ...}"))?;
            state.auth().refresh(&token).await?
        }
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                format!("grant type `{other}` is not supported"),
            )
            .with_hint("use grant_type=password or grant_type=refresh_token"));
        }
    };

    Ok((StatusCode::OK, Json(session)).into_response())
}

/// `POST /auth/v1/logout`
///
/// Answers 204 whether or not the token was known. Whether a given refresh
/// token exists is not something an unauthenticated caller may probe for.
pub async fn logout(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    body: Result<Json<RefreshBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    limit(&state, client)?;
    if let Ok(Json(body)) = body
        && let Some(token) = body.refresh_token.as_deref()
    {
        state.auth().logout(token).await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `GET /auth/v1/user`
pub async fn user(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let identity = identity::resolve(state.auth(), &headers)?;
    match identity.user_id() {
        Some(user_id) => {
            let user = state.auth().user(user_id).await?;
            Ok((StatusCode::OK, Json(user)).into_response())
        }
        // The service role is not a user, so it has no account to return.
        None => Err(ApiError::not_authenticated()),
    }
}

/// `POST /auth/v1/recover`
///
/// Always 200 with the same body for an anonymous caller, registered address or
/// not. A service-role caller receives the token itself, because ForgeDB has no
/// way to deliver it and will not log a credential.
pub async fn recover(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<RecoverBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    limit(&state, client)?;
    let identity = identity::resolve(state.auth(), &headers)?;
    let Json(body) = body.map_err(bad_body)?;

    let issued = state.auth().start_recovery(&body.email).await?;

    if identity.role == Role::ServiceRole {
        return Ok(match issued {
            Some(token) => (StatusCode::OK, Json(json!({ "recovery": token }))).into_response(),
            None => (
                StatusCode::OK,
                Json(json!({ "recovery": serde_json::Value::Null })),
            )
                .into_response(),
        });
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// `POST /auth/v1/reset`
pub async fn reset(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    body: Result<Json<ResetBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    limit(&state, client)?;
    let Json(body) = body.map_err(bad_body)?;
    state
        .auth()
        .reset_password(&body.token, &body.password)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Applies the auth rate limit, by client address.
fn limit(state: &AppState, client: SocketAddr) -> Result<(), ApiError> {
    if state.limiter().check(client.ip()) {
        return Ok(());
    }
    tracing::warn!("rate limit reached for an authentication route");
    Err(ApiError::rate_limited())
}

/// Reads `grant_type` out of the query string.
fn grant_type(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(raw).ok()?;
    pairs
        .into_iter()
        .find(|(key, _)| key == "grant_type")
        .map(|(_, value)| value)
}

/// Turns a body rejection into an error that says nothing about the body.
///
/// A credential body is never echoed: `details` would otherwise carry the
/// password straight back into a client's logs.
fn bad_body(rejection: axum::extract::rejection::JsonRejection) -> ApiError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "the request body is too large",
        );
    }
    ApiError::invalid_body("the request body is not valid JSON for this endpoint")
}
