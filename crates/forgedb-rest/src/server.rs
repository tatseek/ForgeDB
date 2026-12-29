//! Listener construction, routing and graceful shutdown.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use forgedb_core::config::ServerConfig;
use forgedb_core::cors::CorsPolicy;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

use crate::auth;
use crate::cors;
use crate::data;
use crate::health::health;
use crate::state::AppState;

/// Errors raised while binding or serving.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The configured address could not be bound.
    #[error("could not bind {addr}")]
    Bind {
        /// The address that was attempted.
        addr: SocketAddr,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// The listener failed while accepting connections.
    #[error("http server failed")]
    Serve(#[source] std::io::Error),
    /// The bound address could not be read back from the listener.
    #[error("could not read local address")]
    LocalAddr(#[source] std::io::Error),
    /// `server.cors_allowed_origins` does not describe a usable policy.
    #[error("server.cors_allowed_origins is not usable")]
    Cors {
        /// Which entry was refused, and why.
        #[source]
        source: forgedb_core::cors::OriginError,
    },
    /// The configured certificate and key do not describe a usable listener.
    #[error("TLS is configured but not usable")]
    Tls {
        /// What was wrong with the certificate or key.
        #[source]
        source: crate::tls::TlsError,
    },
    /// The certificate and key were not configured as a pair.
    #[error("TLS is half configured")]
    TlsConfig {
        /// Which half was missing.
        #[source]
        source: forgedb_core::tls::TlsConfigError,
    },
}

/// Builds the ForgeDB router.
///
/// Every route must be reachable only through this function, so that
/// cross-cutting layers — body limits now, authentication and policy
/// enforcement later — cannot be bypassed by an alternate entry point.
pub fn router(config: &ServerConfig, policy: &CorsPolicy, state: AppState) -> Router {
    let router = Router::new()
        .route("/health", get(health))
        .route("/auth/v1/signup", post(auth::signup))
        .route("/auth/v1/token", post(auth::token))
        .route("/auth/v1/logout", post(auth::logout))
        .route("/auth/v1/user", get(auth::user))
        .route("/auth/v1/recover", post(auth::recover))
        .route("/auth/v1/reset", post(auth::reset))
        .route(
            "/rest/v1/{table}",
            get(data::select)
                .post(data::insert)
                .patch(data::update)
                .delete(data::delete)
                .fallback(data::method_not_allowed),
        )
        .with_state(state)
        .layer(RequestBodyLimitLayer::new(config.max_body_bytes));

    // Outside the body limit, so a preflight — which carries no body — is
    // answered without reference to it; inside tracing, so preflights are
    // logged like any other request. `None` when CORS is off, and then no
    // header is added anywhere.
    let router = match cors::layer(policy) {
        Some(layer) => router.layer(layer),
        None => router,
    };

    router.layer(TraceLayer::new_for_http())
}

/// A bound, not-yet-serving ForgeDB HTTP server.
#[derive(Debug)]
pub struct Server {
    listener: std::net::TcpListener,
    addr: SocketAddr,
    router: Router,
    shutdown_grace: Duration,
    /// `Some` when the listener will speak TLS; `None` for plain HTTP.
    tls: Option<Arc<rustls::ServerConfig>>,
}

impl Server {
    /// Binds the configured address without beginning to serve.
    ///
    /// Binding separately from serving lets callers report the real port — which
    /// matters when the config requests port 0 — before traffic starts.
    pub async fn bind(config: &ServerConfig, state: AppState) -> Result<Self, ServeError> {
        // Already validated as the config loaded; re-parsing here keeps the
        // policy next to the layer that applies it, and a flag that bypassed
        // the loader cannot smuggle a malformed origin through.
        let policy = forgedb_core::cors::policy(&config.cors_allowed_origins)
            .map_err(|source| ServeError::Cors { source })?;

        // Same reasoning: the pair is resolved again rather than trusted, and
        // the certificate is read before the port is bound, so a bad pair
        // fails without ever having accepted a connection.
        let tls = forgedb_core::tls::paths(
            config.tls_certificate_path.as_deref(),
            config.tls_key_path.as_deref(),
        )
        .map_err(|source| ServeError::TlsConfig { source })?;
        let tls = match tls {
            Some(paths) => Some(Arc::new(
                crate::tls::server_config(&paths.certificate, &paths.key)
                    .map_err(|source| ServeError::Tls { source })?,
            )),
            None => None,
        };

        let addr = SocketAddr::new(config.host, config.port);
        let listener = std::net::TcpListener::bind(addr)
            .map_err(|source| ServeError::Bind { addr, source })?;
        // axum-server drives the accept loop itself and needs a listener that
        // does not block its runtime thread.
        listener
            .set_nonblocking(true)
            .map_err(|source| ServeError::Bind { addr, source })?;
        let addr = listener.local_addr().map_err(ServeError::LocalAddr)?;

        Ok(Self {
            listener,
            addr,
            router: router(config, &policy, state),
            shutdown_grace: Duration::from_secs(config.shutdown_grace_seconds),
            tls,
        })
    }

    /// The address actually bound, with any ephemeral port resolved.
    pub fn local_addr(&self) -> Result<SocketAddr, ServeError> {
        Ok(self.addr)
    }

    /// Whether this listener will speak TLS.
    pub fn is_tls(&self) -> bool {
        self.tls.is_some()
    }

    /// Serves until `shutdown` resolves, then drains in-flight requests.
    ///
    /// Draining is bounded by `server.shutdown_grace_seconds`; connections still
    /// open when that elapses are dropped, and the event is logged.
    pub async fn run<S>(self, shutdown: S) -> Result<(), ServeError>
    where
        S: Future<Output = ()> + Send + 'static,
    {
        let (tx, rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            shutdown.await;
            let _ = tx.send(true);
        });

        // `into_make_service_with_connect_info` is what gives the auth routes
        // the client address they rate-limit on. Without it they would share
        // one bucket, and one client could lock everyone else out.
        let service = self
            .router
            .into_make_service_with_connect_info::<SocketAddr>();

        let handle: Handle<SocketAddr> = Handle::new();
        {
            // `None`, not the grace period: axum-server drains indefinitely and
            // the deadline below is what bounds it, so the two listeners and
            // the pre-TLS behaviour all stop the same way.
            let handle = handle.clone();
            let mut rx = rx.clone();
            tokio::spawn(async move {
                let _ = rx.wait_for(|fired| *fired).await;
                tracing::info!("shutdown signal received; draining in-flight requests");
                handle.graceful_shutdown(None);
            });
        }

        let grace = self.shutdown_grace;
        let deadline = {
            let mut rx = rx;
            async move {
                let _ = rx.wait_for(|fired| *fired).await;
                tokio::time::sleep(grace).await;
            }
        };

        match self.tls {
            Some(tls) => {
                let serve =
                    axum_server::from_tcp_rustls(self.listener, RustlsConfig::from_config(tls))
                        .map_err(ServeError::Serve)?
                        .handle(handle)
                        .serve(service);
                drive(serve, deadline, grace).await
            }
            None => {
                let serve = axum_server::from_tcp(self.listener)
                    .map_err(ServeError::Serve)?
                    .handle(handle)
                    .serve(service);
                drive(serve, deadline, grace).await
            }
        }
    }
}

/// Runs the server until it stops on its own or the grace period elapses.
///
/// One implementation for both listeners: a plain and a TLS server must not be
/// able to drift into different shutdown behaviour, because only one of them
/// would then be the one the tests cover.
async fn drive<S, D>(serve: S, deadline: D, grace: Duration) -> Result<(), ServeError>
where
    S: Future<Output = std::io::Result<()>>,
    D: Future<Output = ()>,
{
    tokio::select! {
        result = serve => result.map_err(ServeError::Serve),
        () = deadline => {
            tracing::warn!(
                grace_seconds = grace.as_secs(),
                "shutdown grace period elapsed; dropping remaining connections",
            );
            Ok(())
        }
    }
}
