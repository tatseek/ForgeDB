//! Shutdown signal handling.

/// Resolves on the first shutdown signal this platform can deliver.
///
/// On Unix both `SIGINT` and `SIGTERM` are honoured so that container runtimes
/// get a clean stop rather than a kill.
pub async fn signal() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            // Without a working handler, never resolve: the operator can still
            // stop the process, and we must not shut down spuriously.
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut stream) => {
                    stream.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = interrupt => {},
            () = terminate => {},
        }
    }

    #[cfg(not(unix))]
    interrupt.await;
}
