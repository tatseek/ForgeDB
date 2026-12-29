//! One connection to the server, plain or encrypted.
//!
//! Requests are written and responses parsed by hand rather than through an
//! HTTP client, for the same reason the integration tests do it: the point is
//! to measure ForgeDB, and a client library would put its own connection pool,
//! its own buffering and its own retries in the measurement.

use std::io;
use std::sync::Arc;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// A request to send, pre-rendered except for the connection it goes on.
#[derive(Debug, Clone)]
pub struct Request {
    /// HTTP method.
    pub method: &'static str,
    /// Path and query.
    pub path: String,
    /// JSON body, when the method takes one.
    pub body: Option<String>,
    /// Bearer token, when the case is authenticated.
    pub token: Option<String>,
}

/// An open connection, either cleartext or TLS.
#[derive(Debug)]
pub enum Conn {
    /// Plain TCP.
    Plain(TcpStream),
    /// TCP with TLS over it.
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl Conn {
    /// Opens a connection, completing the TLS handshake when configured.
    pub async fn open(
        addr: &str,
        host: &str,
        tls: Option<&Arc<rustls::ClientConfig>>,
    ) -> io::Result<Self> {
        let tcp = TcpStream::connect(addr).await?;
        // Without this, small requests wait on Nagle's algorithm and the
        // measurement is of a 40 ms timer rather than of the server.
        tcp.set_nodelay(true)?;
        match tls {
            None => Ok(Self::Plain(tcp)),
            Some(config) => {
                let connector = tokio_rustls::TlsConnector::from(Arc::clone(config));
                let name = rustls_pki_types::ServerName::try_from(host.to_owned())
                    .map_err(|_| io::Error::other(format!("`{host}` is not a server name")))?;
                Ok(Self::Tls(Box::new(connector.connect(name, tcp).await?)))
            }
        }
    }

    async fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Plain(stream) => stream.write_all(bytes).await,
            Self::Tls(stream) => stream.write_all(bytes).await,
        }
    }

    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf).await,
            Self::Tls(stream) => stream.read(buf).await,
        }
    }

    /// Sends one request and reads its whole response.
    ///
    /// Returns the status and the body. The body is read to completion even
    /// when it is not needed, so the next request on this connection starts at
    /// a response boundary rather than part way through one.
    pub async fn round_trip(&mut self, host: &str, request: &Request) -> io::Result<(u16, String)> {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: {host}\r\n",
            request.method, request.path
        );
        if let Some(token) = &request.token {
            head.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        match &request.body {
            Some(body) => {
                head.push_str("Content-Type: application/json\r\n");
                head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                head.push_str(body);
            }
            None => head.push_str("\r\n"),
        }
        self.write_all(head.as_bytes()).await?;

        let mut buffer = Vec::with_capacity(8192);
        let mut chunk = [0u8; 8192];
        loop {
            let read = self.read(&mut chunk).await?;
            if read == 0 {
                return Err(io::Error::other("the connection closed mid-response"));
            }
            buffer.extend_from_slice(&chunk[..read]);

            let Some(end) = find(&buffer, b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(0);
            if buffer.len() < end + 4 + length {
                continue;
            }

            let status = headers
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse().ok())
                .ok_or_else(|| io::Error::other("no status line in the response"))?;
            let body = String::from_utf8_lossy(&buffer[end + 4..end + 4 + length]).into_owned();
            return Ok((status, body));
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Builds a client that trusts exactly the certificates in `ca`.
///
/// There is no option to skip verification. A load generator that accepted any
/// certificate would be measuring a handshake nobody would deploy.
pub fn tls_config(ca: &std::path::Path) -> Result<rustls::ClientConfig, crate::Error> {
    let pem = std::fs::read(ca).map_err(|source| crate::Error::ReadCa {
        path: ca.to_path_buf(),
        source,
    })?;
    let mut store = rustls::RootCertStore::empty();
    let mut found = 0usize;
    for certificate in rustls_pemfile::certs(&mut pem.as_slice()) {
        let certificate = certificate.map_err(|source| crate::Error::ReadCa {
            path: ca.to_path_buf(),
            source,
        })?;
        store
            .add(certificate)
            .map_err(|source| crate::Error::Tls(Box::new(source)))?;
        found += 1;
    }
    if found == 0 {
        return Err(crate::Error::EmptyCa {
            path: ca.to_path_buf(),
        });
    }

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|source| crate::Error::Tls(Box::new(source)))?
        .with_root_certificates(store)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}
