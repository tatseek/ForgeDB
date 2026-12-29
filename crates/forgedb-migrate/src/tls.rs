//! TLS to the migration target.
//!
//! A migration carries every row of a database over one connection, so an
//! unencrypted one on anything but a loopback or a private network exposes the
//! whole dataset. This module is how that connection gets encrypted.
//!
//! One decision shapes it: **there is no "encrypt but do not verify" mode.**
//! PostgreSQL's `sslmode=require` does exactly that, and it is the setting
//! that looks secure while defending against nothing — an attacker who can
//! redirect the connection presents their own certificate and reads the rows
//! as they pass. ForgeDB either verifies the server's identity or does not use
//! TLS at all, and says which it is doing.
//!
//! Verification is the platform's usual one: the certificate must chain to a
//! trusted root and must name the host being connected to. A private
//! certificate authority — which is how most internal PostgreSQL servers are
//! set up — is supplied with `--tls-root-certificate`, and *replaces* the
//! public roots rather than being added to them, because a server that should
//! present an internal certificate has no business presenting a public one.
//!
//! See [ADR-0028].
//!
//! [ADR-0028]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::CertificateDer;
use tokio_postgres_rustls::MakeRustlsConnect;

/// Why TLS to the target could not be configured.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TargetTlsError {
    /// The root certificate file could not be read.
    #[error("could not read the root certificate `{path}`")]
    Read {
        /// The file that could not be read.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// The file parsed but held no certificate.
    #[error(
        "`{path}` contains no certificate. A PEM certificate begins with \
         `-----BEGIN CERTIFICATE-----`"
    )]
    Empty {
        /// The file that held none.
        path: PathBuf,
    },
    /// rustls refused a certificate in the file.
    #[error("`{path}` holds a certificate rustls will not accept as a root")]
    Rejected {
        /// The file holding it.
        path: PathBuf,
        /// What rustls said.
        #[source]
        source: rustls::Error,
    },
}

/// How the migration should reach its target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TargetTls {
    /// Plain TCP. Correct for a loopback socket, and for nothing on a network.
    #[default]
    Disabled,
    /// TLS, verified against the platform's trusted roots.
    PublicRoots,
    /// TLS, verified against exactly the roots in this file.
    PrivateRoot(PathBuf),
}

impl TargetTls {
    /// Resolves the two command-line flags into one decision.
    pub fn from_flags(enabled: bool, root: Option<&Path>) -> Self {
        match (enabled, root) {
            // Naming a root certificate is itself a request for TLS: an
            // operator who passed one and got a cleartext connection would
            // have been silently ignored.
            (_, Some(path)) => Self::PrivateRoot(path.to_path_buf()),
            (true, None) => Self::PublicRoots,
            (false, None) => Self::Disabled,
        }
    }

    /// Whether this connection will be encrypted.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Disabled)
    }

    /// One line for the migration report.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Disabled => "off (the connection is cleartext)",
            Self::PublicRoots => "on, verified against the public roots",
            Self::PrivateRoot(_) => "on, verified against the given root certificate",
        }
    }
}

/// Builds the connector for a verified TLS connection.
pub fn connector(tls: &TargetTls) -> Result<Option<MakeRustlsConnect>, TargetTlsError> {
    let roots = match tls {
        TargetTls::Disabled => return Ok(None),
        TargetTls::PublicRoots => RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        },
        TargetTls::PrivateRoot(path) => private_root(path)?,
    };

    // The provider is named rather than taken from a process-global default,
    // so nothing else in the process can change what cryptography is used.
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|source| TargetTlsError::Rejected {
            path: PathBuf::from("<built-in defaults>"),
            source,
        })?
        .with_root_certificates(roots)
        // ForgeDB authenticates to PostgreSQL with a password in the
        // connection string, not with a client certificate.
        .with_no_client_auth();

    Ok(Some(MakeRustlsConnect::new(config)))
}

/// Reads a root certificate file into a store holding only its certificates.
fn private_root(path: &Path) -> Result<RootCertStore, TargetTlsError> {
    let pem = std::fs::read(path).map_err(|source| TargetTlsError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let certificates: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut pem.as_slice())
        .collect::<Result<_, _>>()
        .map_err(|source| TargetTlsError::Read {
            path: path.to_path_buf(),
            source,
        })?;
    if certificates.is_empty() {
        return Err(TargetTlsError::Empty {
            path: path.to_path_buf(),
        });
    }

    let mut store = RootCertStore::empty();
    for certificate in certificates {
        store
            .add(certificate)
            .map_err(|source| TargetTlsError::Rejected {
                path: path.to_path_buf(),
                source,
            })?;
    }
    Ok(store)
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn no_flags_means_a_cleartext_connection() {
        let tls = TargetTls::from_flags(false, None);
        assert_eq!(tls, TargetTls::Disabled);
        assert!(!tls.is_enabled());
        // `MakeRustlsConnect` has no `Debug`, so these match rather than unwrap.
        assert!(matches!(connector(&tls), Ok(None)));
    }

    #[test]
    fn the_flag_alone_verifies_against_the_public_roots() {
        let tls = TargetTls::from_flags(true, None);
        assert_eq!(tls, TargetTls::PublicRoots);
        assert!(matches!(connector(&tls), Ok(Some(_))));
    }

    #[test]
    fn a_root_certificate_implies_tls_rather_than_being_ignored() {
        // An operator who passes a root certificate and gets a cleartext
        // connection has been silently overruled.
        let tls = TargetTls::from_flags(false, Some(Path::new("ca.pem")));
        assert_eq!(tls, TargetTls::PrivateRoot(PathBuf::from("ca.pem")));
        assert!(tls.is_enabled());
    }

    #[test]
    fn a_root_certificate_file_that_is_not_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("ca.pem");
        std::fs::write(&junk, "not a certificate\n").unwrap();
        let Err(error) = connector(&TargetTls::PrivateRoot(junk)) else {
            panic!("a file holding no certificate must be refused");
        };
        assert!(matches!(error, TargetTlsError::Empty { .. }), "{error}");

        let absent = dir.path().join("absent.pem");
        let Err(error) = connector(&TargetTls::PrivateRoot(absent)) else {
            panic!("a missing file must be refused");
        };
        assert!(matches!(error, TargetTlsError::Read { .. }), "{error}");
        assert!(error.to_string().contains("absent.pem"), "{error}");
    }
}
