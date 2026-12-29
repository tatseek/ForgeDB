//! Which certificate and key the listener should present.
//!
//! This module holds the *decision* — whether TLS is on, and which two files
//! it names — and nothing about X.509 or rustls. Loading and validating the
//! files belongs to `forgedb-rest`, which is the only crate that should carry
//! a TLS implementation. `forgedb-core` sits beneath every other crate, so a
//! dependency added here is a dependency added everywhere.
//!
//! Two rules shape it:
//!
//! 1. **Both files or neither.** A certificate without a key is not a weaker
//!    TLS configuration; it is an operator who thinks TLS is on when it is
//!    off. That is refused by name as the config loads.
//! 2. **Paths, not contents.** The private key lives in a file with its own
//!    permissions, and `forgedb.toml` names it rather than holding it. This is
//!    not an exception to [ADR-0001]'s rule that secrets are environment-only:
//!    a *path* is not a secret, and the key never enters the config at all.
//!
//! [ADR-0001]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use std::path::{Path, PathBuf};

/// The certificate and key a TLS listener will present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPaths {
    /// PEM file holding the server certificate, then any intermediates.
    pub certificate: PathBuf,
    /// PEM file holding the matching private key.
    pub key: PathBuf,
}

/// Why the configured pair does not describe a usable listener.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TlsConfigError {
    /// A certificate was given without a key.
    #[error(
        "server.tls_certificate_path is set but server.tls_key_path is not. \
         TLS needs both, and starting without it would serve plain HTTP on a \
         port you believe is encrypted"
    )]
    CertificateWithoutKey,
    /// A key was given without a certificate.
    #[error(
        "server.tls_key_path is set but server.tls_certificate_path is not. \
         TLS needs both, and starting without it would serve plain HTTP on a \
         port you believe is encrypted"
    )]
    KeyWithoutCertificate,
}

/// Resolves the configured pair into a decision.
///
/// `None` means plain HTTP, which is the default and what ForgeDB did before
/// TLS existed.
pub fn paths(
    certificate: Option<&Path>,
    key: Option<&Path>,
) -> Result<Option<TlsPaths>, TlsConfigError> {
    match (certificate, key) {
        (None, None) => Ok(None),
        (Some(certificate), Some(key)) => Ok(Some(TlsPaths {
            certificate: certificate.to_path_buf(),
            key: key.to_path_buf(),
        })),
        (Some(_), None) => Err(TlsConfigError::CertificateWithoutKey),
        (None, Some(_)) => Err(TlsConfigError::KeyWithoutCertificate),
    }
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn neither_file_means_plain_http() {
        assert_eq!(paths(None, None).unwrap(), None);
    }

    #[test]
    fn both_files_name_the_pair_to_present() {
        let resolved = paths(Some(Path::new("c.pem")), Some(Path::new("k.pem")))
            .unwrap()
            .unwrap();
        assert_eq!(resolved.certificate, PathBuf::from("c.pem"));
        assert_eq!(resolved.key, PathBuf::from("k.pem"));
    }

    #[test]
    fn one_file_alone_is_refused_rather_than_quietly_serving_plain_http() {
        // The failure this prevents: an operator sets one key, sees the server
        // start, and believes the port is encrypted.
        assert_eq!(
            paths(Some(Path::new("c.pem")), None),
            Err(TlsConfigError::CertificateWithoutKey)
        );
        assert_eq!(
            paths(None, Some(Path::new("k.pem"))),
            Err(TlsConfigError::KeyWithoutCertificate)
        );
    }
}
