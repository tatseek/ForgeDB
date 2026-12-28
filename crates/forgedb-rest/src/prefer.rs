//! The `Prefer` request header.
//!
//! Only `return=` is understood. Unrecognised preferences are ignored rather
//! than rejected, which is what RFC 7240 requires: a preference is a hint, and a
//! server that cannot honour one still answers the request.

use axum::http::HeaderMap;
use forgedb_sql::Returning;

/// Reads `Prefer: return=representation` / `return=minimal`.
///
/// Defaults to minimal, matching PostgREST.
pub fn returning(headers: &HeaderMap) -> Returning {
    let Some(value) = headers.get("prefer").and_then(|value| value.to_str().ok()) else {
        return Returning::Minimal;
    };

    for preference in value.split(',') {
        let preference = preference.trim();
        if let Some(rest) = preference.strip_prefix("return=")
            && rest.trim().eq_ignore_ascii_case("representation")
        {
            return Returning::Representation;
        }
    }
    Returning::Minimal
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn headers(value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert("prefer", value.parse().unwrap());
        map
    }

    #[test]
    fn defaults_to_minimal() {
        assert_eq!(returning(&HeaderMap::new()), Returning::Minimal);
        assert_eq!(returning(&headers("return=minimal")), Returning::Minimal);
    }

    #[test]
    fn recognises_representation() {
        assert_eq!(
            returning(&headers("return=representation")),
            Returning::Representation
        );
        assert_eq!(
            returning(&headers("return=REPRESENTATION")),
            Returning::Representation
        );
    }

    #[test]
    fn finds_the_preference_among_others() {
        assert_eq!(
            returning(&headers("count=exact, return=representation, tx=commit")),
            Returning::Representation,
        );
    }

    #[test]
    fn unrecognised_preferences_are_ignored() {
        assert_eq!(returning(&headers("count=exact")), Returning::Minimal);
        assert_eq!(returning(&headers("nonsense")), Returning::Minimal);
    }
}
