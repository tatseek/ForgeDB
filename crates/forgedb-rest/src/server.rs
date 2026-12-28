//! Listener construction, routing and graceful shutdown.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use forgedb_core::config::ServerConfig;
use tokio::net::TcpListener;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

use crate::auth;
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
}

/// Builds the ForgeDB router.
///
/// Every route must be reachable only through this function, so that
/// cross-cutting layers — body limits now, authentication and policy
/// enforcement later — cannot be bypassed by an alternate entry point.
pub fn router(config: &ServerConfig, state: AppState) -> Router {
    Router::new()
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
        .layer(RequestBodyLimitLayer::new(config.max_body_bytes))
        .layer(TraceLayer::new_for_http())
}

/// A bound, not-yet-serving ForgeDB HTTP server.
#[derive(Debug)]
pub struct Server {
    listener: TcpListener,
    router: Router,
    shutdown_grace: Duration,
}

impl Server {
    /// Binds the configured address without beginning to serve.
    ///
    /// Binding separately from serving lets callers report the real port — which
    /// matters when the config requests port 0 — before traffic starts.
    pub async fn bind(config: &ServerConfig, state: AppState) -> Result<Self, ServeError> {
        let addr = SocketAddr::new(config.host, config.port);
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| ServeError::Bind { addr, source })?;
        Ok(Self {
            listener,
            router: router(config, state),
            shutdown_grace: Duration::from_secs(config.shutdown_grace_seconds),
        })
    }

    /// The address actually bound, with any ephemeral port resolved.
    pub fn local_addr(&self) -> Result<SocketAddr, ServeError> {
        self.listener.local_addr().map_err(ServeError::LocalAddr)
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

        let mut drain_rx = rx.clone();
        let mut serve_rx = rx;
        let grace = self.shutdown_grace;

        // `into_make_service_with_connect_info` is what gives the auth routes
        // the client address they rate-limit on. Without it they would share
        // one bucket, and one client could lock everyone else out.
        let service = self
            .router
            .into_make_service_with_connect_info::<SocketAddr>();

        let serve = axum::serve(self.listener, service).with_graceful_shutdown(async move {
            let _ = serve_rx.wait_for(|fired| *fired).await;
            tracing::info!("shutdown signal received; draining in-flight requests");
        });

        tokio::select! {
            result = serve => result.map_err(ServeError::Serve),
            () = async move {
                let _ = drain_rx.wait_for(|fired| *fired).await;
                tokio::time::sleep(grace).await;
            } => {
                tracing::warn!(
                    grace_seconds = grace.as_secs(),
                    "shutdown grace period elapsed; dropping remaining connections",
                );
                Ok(())
            }
        }
    }
}
