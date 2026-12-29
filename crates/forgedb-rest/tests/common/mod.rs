//! Shared helpers for the HTTP integration tests.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use forgedb_core::config::{AuthConfig, DatabaseConfig, ServerConfig};
use forgedb_db::{Database, Migration};
use forgedb_rest::{AppState, Server};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A running server bound to an ephemeral port, with its own temporary database.
pub struct TestServer {
    pub addr: SocketAddr,
    pub db: Database,
    /// The service-role key this server accepts, for tests that need to bypass
    /// policy the way an operator's own tooling would.
    pub service_key: String,
    /// The certificate this server presents, when it serves TLS. A client must
    /// trust it explicitly: nothing in these tests disables verification.
    pub tls_certificate: Option<rustls_pki_types::CertificateDer<'static>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    _dir: tempfile::TempDir,
}

impl TestServer {
    /// Starts a server with no tables.
    pub async fn start() -> Self {
        Self::start_with(ServerConfig {
            host: IpAddr::from([127, 0, 0, 1]),
            port: 0,
            ..Default::default()
        })
        .await
    }

    /// Starts a server with a specific server configuration.
    pub async fn start_with(server_config: ServerConfig) -> Self {
        Self::start_full(server_config, AuthConfig::default()).await
    }

    /// Starts a server with a specific authentication configuration.
    pub async fn start_auth(auth_config: AuthConfig) -> Self {
        Self::start_full(
            ServerConfig {
                host: IpAddr::from([127, 0, 0, 1]),
                port: 0,
                ..Default::default()
            },
            auth_config,
        )
        .await
    }

    /// Starts a server that speaks TLS, with a certificate generated for it.
    pub async fn start_tls() -> Self {
        Self::start_full_tls(
            ServerConfig {
                host: IpAddr::from([127, 0, 0, 1]),
                port: 0,
                ..Default::default()
            },
            AuthConfig::default(),
            true,
        )
        .await
    }

    /// Starts a server with both configurations given.
    pub async fn start_full(server_config: ServerConfig, auth_config: AuthConfig) -> Self {
        Self::start_full_tls(server_config, auth_config, false).await
    }

    /// Starts a server, optionally generating and configuring a certificate.
    pub async fn start_full_tls(
        mut server_config: ServerConfig,
        auth_config: AuthConfig,
        tls: bool,
    ) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let tls_certificate = tls.then(|| {
            let generated = self_signed("localhost");
            let (certificate, key) = write_pair(dir.path(), &generated);
            server_config.tls_certificate_path = Some(certificate);
            server_config.tls_key_path = Some(key);
            generated.der
        });
        let db_config = DatabaseConfig {
            path: dir.path().join("test.db"),
            ..Default::default()
        };
        let db = Database::open(&db_config).await.expect("open database");

        // Fixed, test-local secrets, passed through the same lookup closure the
        // binary uses. Nothing here touches the process environment, so tests
        // stay independent when run in parallel.
        //
        // The signing key is distinct per server, so a token minted by one test
        // server is genuinely meaningless to another.
        static SERVER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let ordinal = SERVER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let service_key = "test-service-role-key-0123456789abcdef".to_owned();
        let jwt_secret = format!("test-jwt-secret-long-enough-for-hs256-{ordinal:016x}");
        let lookup = {
            let service_key = service_key.clone();
            let jwt_secret = jwt_secret.clone();
            move |key: &str| match key {
                forgedb_auth::SERVICE_ROLE_ENV => Some(service_key.clone()),
                forgedb_auth::JWT_SECRET_ENV => Some(jwt_secret.clone()),
                _ => None,
            }
        };
        let auth = forgedb_rest::prepare(&db, &auth_config, &lookup)
            .await
            .expect("prepare auth");

        let state = AppState::new(db.clone(), auth, auth_config.rate_limit_per_minute);
        let server = Server::bind(&server_config, state)
            .await
            .expect("bind ephemeral port");
        let addr = server.local_addr().expect("read bound address");

        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = server
                .run(async move {
                    let _ = rx.await;
                })
                .await;
        });

        Self {
            addr,
            db,
            service_key,
            tls_certificate,
            stop: Some(stop),
            _dir: dir,
        }
    }

    /// Creates a table through a migration, as a real project would.
    pub async fn migrate(&self, version: i64, name: &str, sql: &str) {
        self.db
            .migrate(vec![Migration {
                version,
                name: name.to_owned(),
                sql: sql.to_owned(),
            }])
            .await
            .expect("migration applies");
    }

    /// Sends a request and returns the status and body.
    pub async fn request(&self, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
        let (status, body, _) = self.request_full(method, path, body, &[]).await;
        (status, body)
    }

    /// Sends a request carrying extra headers.
    pub async fn request_with(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> (u16, String) {
        let (status, body, _) = self.request_full(method, path, body, headers).await;
        (status, body)
    }

    /// Sends a request and returns status, body and the raw response head.
    pub async fn request_full(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> (u16, String, String) {
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.addr
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(body) = body {
            request.push_str("Content-Type: application/json\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        if let Some(body) = body {
            request.push_str(body);
        }

        let mut stream = tokio::net::TcpStream::connect(self.addr)
            .await
            .expect("connect");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .await
            .expect("read response");

        let status: u16 = response
            .lines()
            .next()
            .expect("status line")
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status");
        let (head, body) = response
            .split_once("\r\n\r\n")
            .map_or(("", ""), |(head, body)| (head, body));
        (status, body.to_owned(), head.to_owned())
    }

    /// Sends a GET and parses the body as JSON.
    pub async fn get_json(&self, path: &str) -> (u16, serde_json::Value) {
        let (status, body) = self.request("GET", path, None).await;
        (status, json(&body))
    }

    /// Sends a POST and returns status and raw body.
    pub async fn post_json(&self, path: &str, body: serde_json::Value) -> (u16, String) {
        self.request("POST", path, Some(&body.to_string())).await
    }

    /// Sends a request with a JSON body and extra headers.
    pub async fn send_json(
        &self,
        method: &str,
        path: &str,
        body: serde_json::Value,
        headers: &[(&str, &str)],
    ) -> (u16, String) {
        self.request_with(method, path, Some(&body.to_string()), headers)
            .await
    }
}

/// Parses a response body as JSON, failing loudly when it is not.
pub fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("body is not json ({error}): {body}"))
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl TestServer {
    /// The `Authorization` header value for the service role.
    pub fn service_header(&self) -> String {
        format!("Bearer {}", self.service_key)
    }

    /// Creates an account and returns its access token, refresh token and id.
    pub async fn sign_up(&self, email: &str, password: &str) -> (String, String, String) {
        let (status, body) = self
            .post_json(
                "/auth/v1/signup",
                serde_json::json!({ "email": email, "password": password }),
            )
            .await;
        assert_eq!(status, 200, "signup failed: {body}");
        let value = json(&body);
        (
            value["access_token"]
                .as_str()
                .expect("access token")
                .to_owned(),
            value["refresh_token"]
                .as_str()
                .expect("refresh token")
                .to_owned(),
            value["user"]["id"].as_str().expect("user id").to_owned(),
        )
    }

    /// Applies a migration using ForgeDB's own policy helpers.
    pub async fn enable_rls(&self, table: &str, version: i64, policies: &str) {
        let sql = format!("{}\n{policies}", forgedb_rls::enable_rls_sql(table));
        self.migrate(version, "policies", &sql).await;
    }
}

/// The value of one response header, matched without regard to case.
///
/// HTTP header names are case-insensitive, and nothing guarantees the casing a
/// layer chooses, so a test that matched exactly would be testing hyperium
/// rather than ForgeDB.
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (field, value) = line.split_once(':')?;
        field
            .trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim())
    })
}

/// Whether the response carried any CORS header at all.
pub fn has_any_cors_header(head: &str) -> bool {
    head.lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .any(|(field, _)| {
            field
                .trim()
                .to_ascii_lowercase()
                .starts_with("access-control-")
        })
}

/// Builds the same state a [`TestServer`] would and reports whether binding
/// succeeded, for tests that need to observe `Server::bind` refusing a config.
pub async fn bind_outcome(server_config: ServerConfig) -> Result<(), forgedb_rest::ServeError> {
    let dir = tempfile::tempdir().expect("temp dir");
    let db_config = DatabaseConfig {
        path: dir.path().join("test.db"),
        ..Default::default()
    };
    let db = Database::open(&db_config).await.expect("open database");
    let auth_config = AuthConfig::default();
    let lookup = |key: &str| match key {
        forgedb_auth::SERVICE_ROLE_ENV => Some("test-service-role-key-0123456789abcdef".to_owned()),
        forgedb_auth::JWT_SECRET_ENV => {
            Some("test-jwt-secret-long-enough-for-hs256-bind".to_owned())
        }
        _ => None,
    };
    let auth = forgedb_rest::prepare(&db, &auth_config, &lookup)
        .await
        .expect("prepare auth");
    let state = AppState::new(db.clone(), auth, auth_config.rate_limit_per_minute);
    let outcome = Server::bind(&server_config, state).await.map(|_| ());
    db.close().await;
    outcome
}

/// A self-signed certificate and its key, generated for one test.
pub struct Generated {
    pub certificate_pem: String,
    pub key_pem: String,
    pub der: rustls_pki_types::CertificateDer<'static>,
}

/// Generates a certificate valid for `name`.
///
/// Self-signed, and trusted by the test client only because the test hands it
/// to that client explicitly. No test here turns verification off.
pub fn self_signed(name: &str) -> Generated {
    let generated =
        rcgen::generate_simple_self_signed(vec![name.to_owned()]).expect("generate certificate");
    Generated {
        certificate_pem: generated.cert.pem(),
        key_pem: generated.signing_key.serialize_pem(),
        der: generated.cert.der().clone(),
    }
}

/// Writes a certificate and key into `dir`, returning the two paths.
pub fn write_pair(dir: &std::path::Path, generated: &Generated) -> (PathBuf, PathBuf) {
    let certificate = dir.join("cert.pem");
    let key = dir.join("key.pem");
    std::fs::write(&certificate, &generated.certificate_pem).expect("write certificate");
    std::fs::write(&key, &generated.key_pem).expect("write key");
    (certificate, key)
}

/// A TLS client that trusts exactly the certificates given, and nothing else.
pub fn tls_client(roots: &[rustls_pki_types::CertificateDer<'static>]) -> rustls::ClientConfig {
    let mut store = rustls::RootCertStore::empty();
    for root in roots {
        store.add(root.clone()).expect("trust the test certificate");
    }
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("safe defaults")
        .with_root_certificates(store)
        .with_no_client_auth()
}

/// What one TLS request observed, beyond its status and body.
#[derive(Debug)]
pub struct TlsResponse {
    pub status: u16,
    pub body: String,
    pub head: String,
    /// The version the handshake settled on.
    pub protocol: Option<rustls::ProtocolVersion>,
    /// The application protocol ALPN selected, if any.
    pub alpn: Option<Vec<u8>>,
}

impl TestServer {
    /// Sends a request over TLS, verifying the certificate against this
    /// server's own.
    pub async fn tls_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> TlsResponse {
        let certificate = self
            .tls_certificate
            .clone()
            .expect("this server was not started with TLS");
        self.tls_request_trusting(method, path, body, headers, &[certificate])
            .await
            .expect("tls request")
    }

    /// Sends a request over TLS trusting exactly `roots`.
    ///
    /// Returns `Err` when the handshake or the connection fails, which is what
    /// a test asserting that TLS is *not* available needs to see.
    pub async fn tls_request_trusting(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
        roots: &[rustls_pki_types::CertificateDer<'static>],
    ) -> std::io::Result<TlsResponse> {
        use tokio_rustls::TlsConnector;

        let connector = TlsConnector::from(std::sync::Arc::new(tls_client(roots)));
        let name = rustls_pki_types::ServerName::try_from("localhost")
            .map_err(|_| std::io::Error::other("bad server name"))?;

        let tcp = tokio::net::TcpStream::connect(self.addr).await?;
        let mut stream = connector.connect(name, tcp).await?;

        let (_, connection) = stream.get_ref();
        let protocol = connection.protocol_version();
        let alpn = connection.alpn_protocol().map(<[u8]>::to_vec);

        let mut request =
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(body) = body {
            request.push_str("Content-Type: application/json\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        if let Some(body) = body {
            request.push_str(body);
        }

        stream.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;

        let status: u16 = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| std::io::Error::other(format!("no status line in {response:?}")))?;
        let (head, body) = response
            .split_once("\r\n\r\n")
            .map_or(("", ""), |(head, body)| (head, body));

        Ok(TlsResponse {
            status,
            body: body.to_owned(),
            head: head.to_owned(),
            protocol,
            alpn,
        })
    }
}

impl TestServer {
    /// Writes raw bytes to the port and returns whatever came back.
    ///
    /// Unlike [`TestServer::request_full`] this parses nothing, so it can be
    /// used where there may be no HTTP response at all.
    pub async fn raw(&self, request: &str) -> std::io::Result<Vec<u8>> {
        let mut stream = tokio::net::TcpStream::connect(self.addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        Ok(response)
    }

    /// Completes a TLS handshake and reports what it negotiated.
    ///
    /// `alpn` is what the *client* offers; an empty list offers none.
    pub async fn tls_handshake(
        &self,
        roots: &[rustls_pki_types::CertificateDer<'static>],
        alpn: &[&[u8]],
    ) -> std::io::Result<(Option<rustls::ProtocolVersion>, Option<Vec<u8>>)> {
        use tokio_rustls::TlsConnector;

        let mut config = tls_client(roots);
        config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();

        let connector = TlsConnector::from(std::sync::Arc::new(config));
        let name = rustls_pki_types::ServerName::try_from("localhost")
            .map_err(|_| std::io::Error::other("bad server name"))?;
        let tcp = tokio::net::TcpStream::connect(self.addr).await?;
        let stream = connector.connect(name, tcp).await?;

        let (_, connection) = stream.get_ref();
        Ok((
            connection.protocol_version(),
            connection.alpn_protocol().map(<[u8]>::to_vec),
        ))
    }

    /// This server's own certificate, for a client that should trust it.
    pub fn tls_roots(&self) -> Vec<rustls_pki_types::CertificateDer<'static>> {
        self.tls_certificate.clone().into_iter().collect()
    }
}
