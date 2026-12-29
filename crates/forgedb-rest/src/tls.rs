//! Loading the certificate and key, and refusing a pair that cannot work.
//!
//! The *decision* — whether TLS is on, and which two files it names — is made
//! in [`forgedb_core::tls`] as the config loads. This module turns that into a
//! [`rustls::ServerConfig`], and everything it can detect it detects at
//! startup rather than at the first handshake.
//!
//! Four things are fixed rather than configurable, because each is a property
//! of what TLS is for rather than a preference:
//!
//! - **The provider is chosen explicitly.** rustls can take one from a
//!   process-global default installed by whoever got there first. ForgeDB
//!   passes `aws-lc-rs` by name, so no dependency and no test ordering can
//!   change what cryptography the server uses. This project has already been
//!   bitten once by an ambient provider: `jsonwebtoken` panicked at its first
//!   signature because none had been installed.
//! - **Protocol versions are rustls's safe defaults**: TLS 1.2 and 1.3. There
//!   is no knob to re-enable TLS 1.0 or 1.1, because rustls does not implement
//!   them — they cannot be turned on by misconfiguration, only by changing the
//!   dependency.
//! - **No client certificates.** ForgeDB authenticates with tokens, and a
//!   second, silent authentication mechanism is a way to be wrong twice.
//! - **ALPN offers `http/1.1` only.** HTTP/2 is not advertised, because
//!   nothing here tests it and this project does not claim what it has not
//!   demonstrated.
//!
//! Errors name the file and what was wrong with it. None of them ever carries
//! file *contents*: a key that failed to parse is still a key.
//!
//! See [ADR-0027] for the reasoning behind each of these.
//!
//! [ADR-0027]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

/// Why the configured certificate and key cannot serve TLS.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    /// The certificate file could not be read.
    #[error("could not read the TLS certificate `{path}`")]
    ReadCertificate {
        /// The file that could not be read.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// The key file could not be read.
    #[error("could not read the TLS key `{path}`")]
    ReadKey {
        /// The file that could not be read.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// The certificate file parsed but held no certificate.
    #[error(
        "`{path}` contains no certificate. A PEM certificate begins with \
         `-----BEGIN CERTIFICATE-----`; a key file is not a certificate"
    )]
    NoCertificate {
        /// The file that held none.
        path: PathBuf,
    },
    /// The key file parsed but held no private key.
    #[error(
        "`{path}` contains no private key. A PEM key begins with \
         `-----BEGIN PRIVATE KEY-----`, `-----BEGIN RSA PRIVATE KEY-----` or \
         `-----BEGIN EC PRIVATE KEY-----`; a certificate is not a key"
    )]
    NoKey {
        /// The file that held none.
        path: PathBuf,
    },
    /// rustls refused the pair, most often because they do not match.
    #[error(
        "the TLS certificate `{certificate}` and key `{key}` were refused; \
         the usual cause is that the key does not belong to the certificate"
    )]
    Pair {
        /// The certificate file.
        certificate: PathBuf,
        /// The key file.
        key: PathBuf,
        /// What rustls said.
        ///
        /// Boxed: `rustls::Error` is a large enum, and this error travels
        /// inside every `Result` the serving path returns.
        #[source]
        source: Box<rustls::Error>,
    },
}

/// Builds the listener's TLS configuration from a certificate and key.
///
/// Reads both files, parses them, and asks rustls to pair them. A key that
/// does not belong to the certificate is refused here, at startup, rather than
/// at the first connection a client makes.
pub fn server_config(certificate: &Path, key: &Path) -> Result<ServerConfig, TlsError> {
    let certificates = read_certificates(certificate)?;
    let private_key = read_key(key)?;

    warn_if_key_is_readable_by_others(key);

    // The provider is named rather than taken from a process-global default.
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|source| TlsError::Pair {
            certificate: certificate.to_path_buf(),
            key: key.to_path_buf(),
            source: Box::new(source),
        })?
        .with_no_client_auth()
        .with_single_cert(certificates, private_key)
        .map_err(|source| TlsError::Pair {
            certificate: certificate.to_path_buf(),
            key: key.to_path_buf(),
            source: Box::new(source),
        })?;

    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Reads the certificate chain, leaf first.
fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let pem = std::fs::read(path).map_err(|source| TlsError::ReadCertificate {
        path: path.to_path_buf(),
        source,
    })?;
    let certificates: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut pem.as_slice())
        .collect::<Result<_, _>>()
        .map_err(|source| TlsError::ReadCertificate {
            path: path.to_path_buf(),
            source,
        })?;
    if certificates.is_empty() {
        return Err(TlsError::NoCertificate {
            path: path.to_path_buf(),
        });
    }
    Ok(certificates)
}

/// Reads the private key, accepting any PEM form rustls understands.
fn read_key(path: &Path) -> Result<PrivateKeyDer<'static>, TlsError> {
    let pem = std::fs::read(path).map_err(|source| TlsError::ReadKey {
        path: path.to_path_buf(),
        source,
    })?;
    rustls_pemfile::private_key(&mut pem.as_slice())
        .map_err(|source| TlsError::ReadKey {
            path: path.to_path_buf(),
            source,
        })?
        .ok_or_else(|| TlsError::NoKey {
            path: path.to_path_buf(),
        })
}

/// Warns when the key file is readable by anyone but its owner.
///
/// A warning rather than a refusal: the mode that is right depends on how the
/// deployment runs ForgeDB, and refusing would break a setup where a group
/// deliberately shares the key. Saying nothing, though, lets a world-readable
/// key sit unnoticed for as long as the server runs.
#[cfg(unix)]
fn warn_if_key_is_readable_by_others(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;

    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        tracing::warn!(
            path = %path.display(),
            mode = format!("{mode:04o}"),
            "the TLS private key is readable by users other than its owner; \
             consider `chmod 600`",
        );
    }
}

/// No-op on platforms without POSIX permission bits.
#[cfg(not(unix))]
fn warn_if_key_is_readable_by_others(_path: &Path) {}
