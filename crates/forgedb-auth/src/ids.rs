//! Identifiers and opaque secrets.
//!
//! Everything here draws from the operating system's CSPRNG. There is no
//! counter, no timestamp and no process id in any value, so one identifier
//! never reveals another.

use rand::Rng as _;
use sha2::{Digest as _, Sha256};

/// A random UUID, version 4, in the canonical lowercase form.
pub fn uuid_v4() -> String {
    let mut bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut bytes);

    // Version 4, variant 1, per RFC 9562 §5.4.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let hex = hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// A 256-bit opaque secret, hex-encoded.
///
/// Used for refresh and recovery tokens. They carry no structure: a holder
/// cannot read a user id or an expiry out of one, and the server stores only
/// its hash.
pub fn opaque_secret() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

/// The value stored in place of a secret.
///
/// SHA-256 rather than a password hash: these are 256-bit random strings, so
/// there is nothing to brute-force, and a lookup has to be a single indexed
/// query rather than a scan.
pub fn fingerprint(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            // Writing to a String cannot fail; the result is discarded rather than
            // unwrapped so this stays within the crate's no-panic rules.
            let _ = write!(text, "{byte:02x}");
            text
        })
}
