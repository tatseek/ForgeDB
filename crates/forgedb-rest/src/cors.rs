//! Translating the configured policy into response headers.
//!
//! The policy itself — what counts as an origin, and what combinations are
//! refused — lives in [`forgedb_core::cors`], where it is validated as the
//! config loads. This module only turns a validated policy into a layer.
//!
//! Three things are fixed rather than configurable, because each is a
//! consequence of what ForgeDB's API actually is rather than a preference:
//!
//! - **Methods**: exactly those the router serves, plus `OPTIONS`.
//! - **Request headers**: exactly those a handler reads — `Authorization`,
//!   `apikey`, `Content-Type` and `Prefer`. Allowing more would let a browser
//!   send headers no handler looks at.
//! - **Credentials are never allowed.** ForgeDB has no cookie authentication,
//!   so a browser has no ambient credential to attach. Tokens travel in the
//!   `Authorization` header, which a page must add deliberately and can only
//!   add if it already holds the token. See [ADR-0026].
//!
//! [ADR-0026]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use axum::http::{HeaderName, HeaderValue, Method, header};
use forgedb_core::cors::CorsPolicy;
use tower_http::cors::{AllowOrigin, CorsLayer};

/// How long a browser may cache a preflight result.
///
/// Ten minutes: long enough that a chatty client is not re-preflighting every
/// request, short enough that tightening the policy takes effect quickly. Not
/// configurable, because a wrong value here is a slow leak of a policy the
/// operator thinks they have already revoked.
const PREFLIGHT_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(600);

/// The `apikey` header, which carries the service-role credential.
const APIKEY: HeaderName = HeaderName::from_static("apikey");

/// The `Prefer` header, which selects whether a mutation returns its rows.
const PREFER: HeaderName = HeaderName::from_static("prefer");

/// Builds the CORS layer, or `None` when the policy is disabled.
///
/// Returning `None` rather than an inert layer matters: a disabled policy must
/// add no headers at all, not empty ones.
pub fn layer(policy: &CorsPolicy) -> Option<CorsLayer> {
    let allow = match policy {
        CorsPolicy::Disabled => return None,
        CorsPolicy::AnyOrigin => {
            tracing::warn!(
                "server.cors_allowed_origins is `*`: every website a user visits may read \
                 any response this server gives an unauthenticated request. For a table \
                 without row-level security that is all of its rows. List the origins \
                 instead unless this API is meant to be public."
            );
            AllowOrigin::any()
        }
        CorsPolicy::Origins(origins) => {
            // Parsed once here. An origin that cannot become a header value
            // is dropped rather than silently matching nothing — but
            // `forgedb_core::cors` has already refused everything that could
            // fail this, so the filter is belt and braces.
            let values: Vec<HeaderValue> = origins
                .iter()
                .filter_map(|origin| HeaderValue::from_str(origin.as_str()).ok())
                .collect();
            tracing::info!(
                origins = values.len(),
                "cross-origin requests allowed from the configured origins"
            );
            AllowOrigin::list(values)
        }
    };

    Some(
        CorsLayer::new()
            .allow_origin(allow)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, APIKEY, PREFER])
            // `Allow` is the only response header a handler sets that a script
            // cannot already read: it is how a 405 says what is permitted.
            .expose_headers([header::ALLOW])
            .max_age(PREFLIGHT_MAX_AGE),
    )
}
