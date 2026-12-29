//! Cross-origin resource sharing policy.
//!
//! CORS is a browser mechanism, and a permissive policy is a security
//! decision, not a convenience. Three rules shape this module:
//!
//! 1. **Off unless configured.** An empty list sends no CORS headers at all,
//!    which is what ForgeDB did before this existed.
//! 2. **No reflection.** An origin is allowed because it is on the operator's
//!    list, never because the request carried it. A server that echoes back
//!    whatever `Origin` it is sent has no policy.
//! 3. **A malformed origin is an error, not a miss.** `https://app.example.com/`
//!    — with the trailing slash — is not an origin, and a browser will never
//!    send it. Accepting it quietly would mean a policy that silently matches
//!    nothing, which looks exactly like a policy that works until it does not.
//!
//! Deliberately absent: `Access-Control-Allow-Credentials`. ForgeDB
//! authenticates with the `Authorization` and `apikey` *headers*, never with
//! cookies, so a browser has no ambient credential to attach and nothing to
//! allow. See [ADR-0026].
//!
//! [ADR-0026]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use std::fmt;

/// What the server will tell a browser about cross-origin access.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CorsPolicy {
    /// No CORS headers are sent. A browser on another origin is refused by the
    /// browser itself, which is the default and the safe one.
    #[default]
    Disabled,
    /// Any origin is allowed: `Access-Control-Allow-Origin: *`.
    ///
    /// Written by an operator who typed `"*"` and nothing else. Every website
    /// a user visits can then read any response this server gives an
    /// unauthenticated request — which, for a table with no row-level
    /// security, is all of it.
    AnyOrigin,
    /// Exactly these origins are allowed, compared literally.
    Origins(Vec<Origin>),
}

impl CorsPolicy {
    /// Whether any CORS header will be sent at all.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

/// A validated web origin: scheme, host and optional port, with nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin(String);

impl Origin {
    /// The origin as a browser would send it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Why one of the configured origins was refused.
///
/// Each variant names the fix, because every one of these is a typo that would
/// otherwise produce a policy matching nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OriginError {
    /// The entry was empty or whitespace.
    #[error("an origin must not be empty")]
    Empty,
    /// `*` was combined with other entries.
    #[error(
        "`*` allows every origin, so listing it alongside {others} other \
         origin(s) is contradictory: use either `*` alone or the explicit list"
    )]
    WildcardWithOthers {
        /// How many other entries were listed.
        others: usize,
    },
    /// No `scheme://`.
    #[error("`{origin}` has no scheme: write `https://{origin}`")]
    NoScheme {
        /// The offending entry.
        origin: String,
    },
    /// A scheme other than http or https.
    #[error("`{origin}` uses the `{scheme}` scheme; only http and https are browser origins")]
    Scheme {
        /// The offending entry.
        origin: String,
        /// The scheme that was found.
        scheme: String,
    },
    /// Anything after the authority.
    #[error(
        "`{origin}` has a path, query or fragment. An origin is scheme, host \
         and port only: write `{suggestion}`"
    )]
    NotJustAnOrigin {
        /// The offending entry.
        origin: String,
        /// The entry with the extra part removed.
        suggestion: String,
    },
    /// Userinfo in the authority.
    #[error("`{origin}` carries credentials; an origin is scheme, host and port only")]
    Credentials {
        /// The offending entry.
        origin: String,
    },
    /// An empty or malformed host.
    #[error("`{origin}` has no host")]
    NoHost {
        /// The offending entry.
        origin: String,
    },
    /// A wildcard inside a host.
    #[error(
        "`{origin}` contains `*`. Wildcard subdomains are not supported: list \
         each origin, or use `*` alone to allow every origin"
    )]
    WildcardHost {
        /// The offending entry.
        origin: String,
    },
    /// A port that is not a number.
    #[error("`{origin}` has a port that is not a number")]
    Port {
        /// The offending entry.
        origin: String,
    },
    /// The scheme's default port, written out.
    ///
    /// Browsers omit it, so this would never match.
    #[error(
        "`{origin}` states the default port for {scheme}. A browser omits it, \
         so this would never match: write `{suggestion}`"
    )]
    DefaultPort {
        /// The offending entry.
        origin: String,
        /// The scheme whose default port was written.
        scheme: String,
        /// The entry with the port removed.
        suggestion: String,
    },
    /// The same origin twice.
    #[error("`{origin}` is listed more than once")]
    Duplicate {
        /// The repeated entry.
        origin: String,
    },
}

/// Builds a policy from the configured list.
///
/// An empty list disables CORS. A list containing exactly `"*"` allows any
/// origin. Anything else must be a list of well-formed origins.
pub fn policy(configured: &[String]) -> Result<CorsPolicy, OriginError> {
    let entries: Vec<&String> = configured
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .collect();

    if entries.len() != configured.len() {
        return Err(OriginError::Empty);
    }
    if entries.is_empty() {
        return Ok(CorsPolicy::Disabled);
    }

    if entries.iter().any(|entry| entry.trim() == "*") {
        if entries.len() > 1 {
            return Err(OriginError::WildcardWithOthers {
                others: entries.len() - 1,
            });
        }
        return Ok(CorsPolicy::AnyOrigin);
    }

    let mut origins: Vec<Origin> = Vec::with_capacity(entries.len());
    for entry in entries {
        let origin = parse(entry)?;
        if origins.contains(&origin) {
            return Err(OriginError::Duplicate {
                origin: origin.0.clone(),
            });
        }
        origins.push(origin);
    }
    Ok(CorsPolicy::Origins(origins))
}

/// Validates one origin, normalising the scheme and host to lower case.
///
/// Browsers send both lower-cased, and an origin comparison is byte-for-byte,
/// so `HTTPS://App.Example.com` would otherwise never match.
pub fn parse(raw: &str) -> Result<Origin, OriginError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OriginError::Empty);
    }

    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(OriginError::NoScheme {
            origin: trimmed.to_owned(),
        });
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(OriginError::Scheme {
            origin: trimmed.to_owned(),
            scheme,
        });
    }

    // Everything after the authority: a path, query or fragment. A trailing
    // slash lands here too, which is the most common mistake of the set.
    if let Some(cut) = rest.find(['/', '?', '#']) {
        return Err(OriginError::NotJustAnOrigin {
            origin: trimmed.to_owned(),
            suggestion: format!("{scheme}://{}", &rest[..cut]),
        });
    }
    if rest.contains('@') {
        return Err(OriginError::Credentials {
            origin: trimmed.to_owned(),
        });
    }
    if rest.contains('*') {
        return Err(OriginError::WildcardHost {
            origin: trimmed.to_owned(),
        });
    }

    // An IPv6 literal is bracketed, and its colons are not a port separator.
    let (host, port) = if let Some(end) = rest.find(']') {
        let (literal, tail) = rest.split_at(end + 1);
        match tail.strip_prefix(':') {
            Some(port) => (literal, Some(port)),
            None if tail.is_empty() => (literal, None),
            None => {
                return Err(OriginError::Port {
                    origin: trimmed.to_owned(),
                });
            }
        }
    } else {
        match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        }
    };

    if host.is_empty() || host == "[]" {
        return Err(OriginError::NoHost {
            origin: trimmed.to_owned(),
        });
    }
    let host = host.to_ascii_lowercase();

    let Some(port) = port else {
        return Ok(Origin(format!("{scheme}://{host}")));
    };

    let number: u16 = port.parse().map_err(|_| OriginError::Port {
        origin: trimmed.to_owned(),
    })?;
    let default = if scheme == "https" { 443 } else { 80 };
    if number == default {
        return Err(OriginError::DefaultPort {
            origin: trimmed.to_owned(),
            scheme,
            suggestion: format!("{}://{host}", if number == 443 { "https" } else { "http" }),
        });
    }

    Ok(Origin(format!("{scheme}://{host}:{number}")))
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn list(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|entry| (*entry).to_owned()).collect()
    }

    #[test]
    fn nothing_configured_means_no_cors_at_all() {
        assert_eq!(policy(&[]).unwrap(), CorsPolicy::Disabled);
        assert!(!CorsPolicy::Disabled.is_enabled());
        assert!(!CorsPolicy::default().is_enabled());
    }

    #[test]
    fn an_ordinary_origin_survives_unchanged() {
        for raw in [
            "https://app.example.com",
            "http://localhost:3000",
            "https://app.example.com:8443",
            "http://127.0.0.1:5173",
        ] {
            assert_eq!(parse(raw).unwrap().as_str(), raw, "parsing {raw}");
        }
    }

    #[test]
    fn scheme_and_host_are_lower_cased_because_browsers_send_them_that_way() {
        // A browser sends `https://app.example.com`. An operator who typed
        // capitals would otherwise have a policy that matches nothing.
        assert_eq!(
            parse("HTTPS://App.Example.COM").unwrap().as_str(),
            "https://app.example.com"
        );
    }

    #[test]
    fn an_ipv6_literal_keeps_its_brackets_and_its_colons() {
        assert_eq!(parse("http://[::1]").unwrap().as_str(), "http://[::1]");
        assert_eq!(
            parse("http://[::1]:8080").unwrap().as_str(),
            "http://[::1]:8080"
        );
        assert!(matches!(
            parse("http://[::1]8080"),
            Err(OriginError::Port { .. })
        ));
    }

    #[test]
    fn a_trailing_slash_is_refused_with_the_origin_that_was_meant() {
        // The most common mistake of the set: a browser never sends a path, so
        // accepting this would be a policy that silently matches nothing.
        let error = parse("https://app.example.com/").unwrap_err();
        assert!(
            matches!(&error, OriginError::NotJustAnOrigin { suggestion, .. }
                if suggestion == "https://app.example.com"),
            "{error}"
        );

        for raw in [
            "https://app.example.com/admin",
            "https://app.example.com?a=1",
            "https://app.example.com#top",
        ] {
            assert!(
                matches!(parse(raw), Err(OriginError::NotJustAnOrigin { .. })),
                "{raw} should not be accepted as an origin"
            );
        }
    }

    #[test]
    fn a_default_port_written_out_is_refused_because_a_browser_omits_it() {
        let error = parse("https://app.example.com:443").unwrap_err();
        assert!(
            matches!(&error, OriginError::DefaultPort { suggestion, .. }
                if suggestion == "https://app.example.com"),
            "{error}"
        );
        assert!(matches!(
            parse("http://app.example.com:80"),
            Err(OriginError::DefaultPort { .. })
        ));

        // The *other* scheme's default port is a real, distinct origin.
        assert_eq!(
            parse("https://app.example.com:80").unwrap().as_str(),
            "https://app.example.com:80"
        );
    }

    #[test]
    fn an_entry_that_is_not_an_origin_is_refused() {
        assert!(matches!(
            parse("app.example.com"),
            Err(OriginError::NoScheme { .. })
        ));
        assert!(matches!(
            parse("ftp://app.example.com"),
            Err(OriginError::Scheme { .. })
        ));
        assert!(matches!(
            parse("file://app.example.com"),
            Err(OriginError::Scheme { .. })
        ));
        assert!(matches!(
            parse("https://user:pass@app.example.com"),
            Err(OriginError::Credentials { .. })
        ));
        assert!(matches!(parse("https://"), Err(OriginError::NoHost { .. })));
        assert!(matches!(
            parse("https://app.example.com:https"),
            Err(OriginError::Port { .. })
        ));
        assert!(matches!(
            parse("https://app.example.com:99999"),
            Err(OriginError::Port { .. })
        ));
        assert!(matches!(parse("   "), Err(OriginError::Empty)));
    }

    #[test]
    fn a_wildcard_subdomain_is_refused_rather_than_guessed_at() {
        // Supporting `*.example.com` would mean inventing a matching rule; the
        // error says what to do instead.
        let error = parse("https://*.example.com").unwrap_err();
        assert!(matches!(error, OriginError::WildcardHost { .. }), "{error}");
    }

    #[test]
    fn a_wildcard_alone_allows_everything_and_alongside_anything_is_an_error() {
        assert_eq!(policy(&list(&["*"])).unwrap(), CorsPolicy::AnyOrigin);
        assert!(CorsPolicy::AnyOrigin.is_enabled());

        let error = policy(&list(&["*", "https://app.example.com"])).unwrap_err();
        assert!(
            matches!(error, OriginError::WildcardWithOthers { others: 1 }),
            "{error}"
        );
    }

    #[test]
    fn a_repeated_origin_is_refused_so_the_list_says_what_it_means() {
        let error = policy(&list(&[
            "https://app.example.com",
            "HTTPS://App.Example.com",
        ]))
        .unwrap_err();
        assert!(matches!(error, OriginError::Duplicate { .. }), "{error}");
    }

    #[test]
    fn an_empty_entry_is_an_error_rather_than_being_skipped() {
        // Skipping it would turn `["https://a.example", ""]` into a shorter
        // policy than the operator wrote, without saying so.
        assert!(matches!(
            policy(&list(&["https://app.example.com", ""])),
            Err(OriginError::Empty)
        ));
    }

    #[test]
    fn a_valid_list_keeps_its_order_and_every_entry() {
        let policy = policy(&list(&[
            "https://app.example.com",
            "http://localhost:3000",
            " https://admin.example.com ",
        ]))
        .unwrap();
        let CorsPolicy::Origins(origins) = policy else {
            panic!("expected an explicit list, got {policy:?}");
        };
        let rendered: Vec<&str> = origins.iter().map(Origin::as_str).collect();
        assert_eq!(
            rendered,
            [
                "https://app.example.com",
                "http://localhost:3000",
                "https://admin.example.com"
            ]
        );
    }
}
