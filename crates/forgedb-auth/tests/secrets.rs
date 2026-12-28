//! The pieces that handle secrets directly.
//!
//! Each of these would fail silently in production: a hash that verifies
//! anything, a `Debug` that prints a key, a verifier that accepts an algorithm
//! it should not.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;

use forgedb_auth::{Claims, JWT_SECRET_ENV, SERVICE_ROLE_ENV, ServiceRoleKey, TokenSigner};
use forgedb_auth::{ids, password};

const SECRET: &str = "a-test-signing-secret-of-adequate-length";

fn signer() -> TokenSigner {
    TokenSigner::new(SECRET.as_bytes(), "forgedb", 3_600).unwrap()
}

#[test]
fn a_hash_is_salted_and_verifies_only_the_right_password() {
    let first = password::hash("correct horse battery staple").unwrap();
    let second = password::hash("correct horse battery staple").unwrap();

    assert_ne!(
        first, second,
        "two hashes of one password must differ, or the salt is not random"
    );
    assert!(first.starts_with("$argon2id$"), "{first}");
    assert!(
        !first.contains("correct horse"),
        "the plaintext must not survive: {first}"
    );

    assert!(password::verify("correct horse battery staple", &first));
    assert!(!password::verify("correct horse battery stapl", &first));
    assert!(!password::verify("", &first));
}

#[test]
fn a_corrupt_stored_hash_verifies_nothing() {
    for stored in [
        "",
        "not-a-hash",
        "$argon2id$garbage",
        "$2b$12$abcdefghijklmnopqrstuv",
    ] {
        assert!(
            !password::verify("anything", stored),
            "`{stored}` must not be a way in",
        );
    }
}

#[test]
fn the_password_policy_bounds_both_ends() {
    assert!(password::validate("12345678", 8).is_ok());
    assert!(password::validate("1234567", 8).is_err());
    assert!(password::validate(&"x".repeat(password::MAX_PASSWORD_LENGTH + 1), 8).is_err());
    // Length is counted in characters, not bytes, so a passphrase of eight
    // non-ASCII characters is eight characters.
    assert!(password::validate("ありがとうござい", 8).is_ok());
}

#[test]
fn addresses_are_normalised_and_obvious_nonsense_is_refused() {
    assert_eq!(
        password::normalize_email("  Ada@Example.COM ").unwrap(),
        "ada@example.com"
    );

    for bad in [
        "",
        "ada",
        "@example.com",
        "ada@",
        "ada@example",
        "ada@@example.com",
        "ada@.com",
        "ada@example..com",
        "ada ndes@example.com",
        "ada\t@example.com",
    ] {
        assert!(
            password::normalize_email(bad).is_err(),
            "`{bad}` must be refused"
        );
    }
}

#[test]
fn identifiers_are_unique_and_well_formed() {
    let ids: HashSet<String> = (0..1_000).map(|_| ids::uuid_v4()).collect();
    assert_eq!(ids.len(), 1_000, "uuids must not repeat");

    let one = ids::uuid_v4();
    assert_eq!(one.len(), 36);
    assert_eq!(one.as_bytes()[14], b'4', "version nibble");
    assert!(
        matches!(one.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
        "variant nibble: {one}",
    );

    let secrets: HashSet<String> = (0..1_000).map(|_| ids::opaque_secret()).collect();
    assert_eq!(secrets.len(), 1_000);
    assert_eq!(
        secrets.iter().next().unwrap().len(),
        64,
        "256 bits, hex-encoded"
    );
}

#[test]
fn a_fingerprint_is_stable_and_is_not_the_secret() {
    let secret = ids::opaque_secret();
    assert_eq!(ids::fingerprint(&secret), ids::fingerprint(&secret));
    assert_ne!(ids::fingerprint(&secret), secret);
    assert_ne!(
        ids::fingerprint(&secret),
        ids::fingerprint("something else")
    );
    assert_eq!(ids::fingerprint(&secret).len(), 64);
}

#[test]
fn a_token_round_trips_and_a_tampered_one_does_not() {
    let signer = signer();
    let (token, expires_at) = signer.issue("user-1").unwrap();

    let claims = signer.verify(&token).unwrap();
    assert_eq!(claims.sub, "user-1");
    assert_eq!(claims.role, "authenticated");
    assert_eq!(claims.iss, "forgedb");
    assert_eq!(claims.exp, expires_at);

    let mut tampered = token.clone();
    tampered.push('x');
    assert!(signer.verify(&tampered).is_err());

    // A different key must not verify this token.
    let other =
        TokenSigner::new(b"a-different-secret-of-adequate-length!!", "forgedb", 3_600).unwrap();
    assert!(
        other.verify(&token).is_err(),
        "a foreign signature verified"
    );
}

#[test]
fn an_unsigned_token_is_refused() {
    // `alg: none` with otherwise valid-looking claims. This is the canonical
    // JWT mistake, so it gets a direct test.
    let header = base64url(br#"{"alg":"none","typ":"JWT"}"#);
    let claims = base64url(
        br#"{"sub":"user-1","role":"authenticated","iss":"forgedb","iat":0,"exp":9999999999,"jti":"x"}"#,
    );
    assert!(signer().verify(&format!("{header}.{claims}.")).is_err());
}

#[test]
fn an_expired_token_is_refused() {
    // Signed with the right key, by hand, with an expiry in the past. The
    // signature is valid; only the clock makes it unacceptable.
    let claims = Claims {
        sub: "user-1".into(),
        role: "authenticated".into(),
        iss: "forgedb".into(),
        iat: 1_000,
        exp: 2_000,
        jti: "x".into(),
    };
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes()).unwrap(),
    )
    .unwrap();

    assert!(
        signer().verify(&token).is_err(),
        "an expired token verified"
    );
}

#[test]
fn a_token_claiming_a_role_it_was_not_issued_is_refused() {
    // Correctly signed, but asserting a role ForgeDB never issues. Accepting
    // it would turn signing-key knowledge into a privilege escalation.
    let claims = Claims {
        sub: "user-1".into(),
        role: "service_role".into(),
        iss: "forgedb".into(),
        iat: 0,
        exp: 9_999_999_999,
        jti: "x".into(),
    };
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes()).unwrap(),
    )
    .unwrap();

    assert!(signer().verify(&token).is_err());
}

#[test]
fn a_token_from_another_issuer_is_refused() {
    let (token, _) = signer().issue("user-1").unwrap();
    let other = TokenSigner::new(SECRET.as_bytes(), "somewhere-else", 3_600).unwrap();
    assert!(other.verify(&token).is_err(), "the issuer must be checked");
}

#[test]
fn a_short_signing_key_is_refused() {
    assert!(TokenSigner::new(b"too short", "forgedb", 3_600).is_err());
}

#[test]
fn an_unset_signing_key_still_produces_a_working_signer() {
    // A first run must work. It is noisy in the log, not fatal.
    let signer = TokenSigner::from_env(|_| None, "forgedb", 3_600).unwrap();
    let (token, _) = signer.issue("user-1").unwrap();
    assert!(signer.verify(&token).is_ok());
}

#[test]
fn the_signing_key_is_read_from_the_environment() {
    let signer = TokenSigner::from_env(
        |key| (key == JWT_SECRET_ENV).then(|| SECRET.to_owned()),
        "forgedb",
        3_600,
    )
    .unwrap();
    let (token, _) = signer.issue("user-1").unwrap();
    assert!(
        self::signer().verify(&token).is_ok(),
        "both signers share one key"
    );
}

#[test]
fn an_unset_service_role_key_refuses_everything() {
    let key = ServiceRoleKey::from_env(|_| None);
    assert!(!key.is_configured());
    assert!(!key.matches(""));
    assert!(!key.matches("anything"));
}

#[test]
fn the_service_role_key_matches_only_itself() {
    let key = ServiceRoleKey::from_env(|name| {
        (name == SERVICE_ROLE_ENV).then(|| "s3cret-key".to_owned())
    });
    assert!(key.is_configured());
    assert!(key.matches("s3cret-key"));
    assert!(!key.matches("s3cret-ke"));
    assert!(!key.matches("s3cret-keyy"));
    assert!(!key.matches("S3CRET-KEY"));
    assert!(!key.matches(""));
}

#[test]
fn debug_output_never_carries_key_material() {
    let signer = signer();
    let rendered = format!("{signer:?}");
    assert!(
        !rendered.contains(SECRET),
        "the signing key was printed: {rendered}"
    );

    let key = ServiceRoleKey::from_env(|name| {
        (name == SERVICE_ROLE_ENV).then(|| "s3cret-key".to_owned())
    });
    let rendered = format!("{key:?}");
    assert!(
        !rendered.contains("s3cret-key"),
        "the service key was printed: {rendered}"
    );
}

/// Base64url without padding, as JWT uses.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let indices = [n >> 18, (n >> 12) & 63, (n >> 6) & 63, n & 63];
        for (position, index) in indices.iter().enumerate() {
            if position <= chunk.len() {
                out.push(char::from(ALPHABET[*index as usize]));
            }
        }
    }
    out
}
