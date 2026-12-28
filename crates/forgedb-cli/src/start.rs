//! The `forgedb start` command.

use clap::Args;
use forgedb_core::config::Config;
use forgedb_rest::Server;

use crate::shutdown;

/// Flags accepted by `forgedb start`.
#[derive(Debug, Args)]
pub struct StartArgs {
    /// Override the configured bind address.
    #[arg(long)]
    host: Option<std::net::IpAddr>,

    /// Override the configured port. Use 0 to let the OS choose.
    #[arg(long)]
    port: Option<u16>,
}

/// Binds the HTTP listener and serves until a shutdown signal arrives.
pub async fn run(mut config: Config, args: StartArgs) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(host) = args.host {
        config.server.host = host;
    }
    if let Some(port) = args.port {
        config.server.port = port;
    }
    // Flags bypass the loader, so re-check before binding.
    config.validate()?;

    let server = Server::bind(&config.server).await?;
    let addr = server.local_addr()?;
    tracing::info!(%addr, "forgedb listening");
    // Printed as well as logged: a JSON log line is not a friendly startup message.
    println!("ForgeDB listening on http://{addr}  (health: http://{addr}/health)");

    server.run(shutdown::signal()).await?;
    tracing::info!("forgedb stopped");
    Ok(())
}
