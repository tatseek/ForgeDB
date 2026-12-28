//! Password hashing and the password policy.

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};

use crate::error::{AuthError, Result};

/// Longest password accepted.
///
/// Argon2 costs time proportional to nothing much here, but accepting an
/// unbounded body as a password is still a way to spend the server's CPU.
/// 1024 characters is far beyond any real passphrase.
pub const MAX_PASSWORD_LENGTH: usize = 1024;

/// A hash of a password nobody knows, computed once on first use.
///
/// Verified against when the address is unknown, so that a sign-in attempt
/// costs the same whether or not the account exists. Without it, response time
/// alone would enumerate accounts.
///
/// Generated rather than hard-coded so that it always parses under whatever
/// Argon2 parameters this build uses, and so that it costs exactly what a real
/// verification costs.
static ABSENT_USER_HASH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Hashes `password` with Argon2id and a fresh random salt.
///
/// The result is a PHC string carrying the algorithm, version, parameters and
/// salt, so a future parameter change verifies old hashes unchanged.
pub fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| AuthError::unavailable(format!("hashing failed: {error}")))
}

/// Whether `password` matches `stored`.
///
/// A stored hash that cannot be parsed is a failed verification, not an error
/// the caller can distinguish: a corrupted row must not become a way in.
pub fn verify(password: &str, stored: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        tracing::error!("a stored password hash could not be parsed; treating it as no match");
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Spends the same work as [`verify`] without any account to verify against.
pub fn verify_absent(password: &str) {
    let placeholder = ABSENT_USER_HASH
        .get_or_init(|| hash(&crate::ids::opaque_secret()).ok())
        .as_deref();
    // `None` means hashing is unavailable, which sign-in reports on its own
    // path. Nothing here should produce a different outcome for an unknown
    // address than for a known one.
    if let Some(stored) = placeholder {
        let _ = verify(password, stored);
    }
}

/// Applies the password policy.
///
/// Length only. Composition rules (a digit, a symbol, mixed case) push people
/// towards predictable substitutions and are not required by NIST SP 800-63B,
/// so ForgeDB does not impose them.
pub fn validate(password: &str, minimum_length: usize) -> Result<()> {
    let length = password.chars().count();
    if length < minimum_length {
        return Err(AuthError::WeakPassword {
            reason: format!("must be at least {minimum_length} characters"),
        });
    }
    if length > MAX_PASSWORD_LENGTH {
        return Err(AuthError::WeakPassword {
            reason: format!("must be at most {MAX_PASSWORD_LENGTH} characters"),
        });
    }
    Ok(())
}

/// Checks and normalises an email address.
///
/// Deliberately not an RFC 5322 parser: ForgeDB only needs a value it can
/// store, index and compare. The address is lowercased so that two spellings
/// of one address cannot become two accounts.
pub fn normalize_email(email: &str) -> Result<String> {
    let trimmed = email.trim();

    let invalid = |reason: &str| AuthError::InvalidEmail {
        reason: reason.to_owned(),
    };

    if trimmed.is_empty() {
        return Err(invalid("must not be empty"));
    }
    if trimmed.len() > 254 {
        return Err(invalid("must be at most 254 characters"));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(invalid("must not contain whitespace"));
    }

    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(invalid("must contain `@`"));
    };
    if local.is_empty() || domain.is_empty() {
        return Err(invalid("must have text on both sides of `@`"));
    }
    if domain.contains('@') {
        return Err(invalid("must contain exactly one `@`"));
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return Err(invalid("domain must contain a dot"));
    }
    if domain.contains("..") {
        return Err(invalid("domain must not contain an empty label"));
    }

    Ok(trimmed.to_lowercase())
}
