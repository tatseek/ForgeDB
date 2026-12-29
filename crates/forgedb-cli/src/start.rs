//! The `forgedb start` command.

use clap::Args;
use forgedb_core::config::Config;
use forgedb_db::Database;
use forgedb_rest::{AppState, Server};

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

    /// Start without applying pending migrations.
    #[arg(long)]
    skip_migrations: bool,
}

/// Opens the database, applies migrations, then serves until shutdown.
pub async fn run(mut config: Config, args: StartArgs) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(host) = args.host {
        config.server.host = host;
    }
    if let Some(port) = args.port {
        config.server.port = port;
    }
    // Flags bypass the loader, so re-check before binding.
    config.validate()?;

    let db = Database::open(&config.database).await?;
    tracing::info!(path = %config.database.path.display(), "database opened");

    // ForgeDB's own tables first: a project's migrations may declare policies,
    // and the tables those rows live in have to exist before they run.
    let auth = forgedb_rest::prepare(&db, &config.auth, |key| std::env::var(key).ok()).await?;
    if !auth.service_role().is_configured() {
        tracing::info!("no service-role key configured; policy cannot be bypassed");
    }

    if args.skip_migrations {
        tracing::warn!("skipping migrations at operator request");
    } else {
        let report = db
            .migrate_from_dir(&config.database.migrations_path)
            .await?;
        if report.changed() {
            println!("Applied {} migration(s).", report.applied.len());
        }
        tracing::info!(
            applied = report.applied.len(),
            already_applied = report.already_applied,
            "migrations up to date",
        );
    }

    // A schema ForgeDB cannot store faithfully is refused here rather than
    // allowed to answer queries wrongly for months. See ADR-0022.
    let problems = forgedb_sql::check_schema(&db.schema().await?);
    if !problems.is_empty() {
        db.close().await;
        let detail = problems
            .iter()
            .map(|problem| format!("  {problem}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "the schema has {} column default(s) ForgeDB cannot store faithfully, so it \
             will not serve queries that would be silently wrong:\n{detail}",
            problems.len(),
        )
        .into());
    }

    let state = AppState::new(db.clone(), auth, config.auth.rate_limit_per_minute);
    let server = Server::bind(&config.server, state).await?;
    let addr = server.local_addr()?;
    // The scheme is read from the server rather than from the config, so the
    // banner cannot say `https` for a listener that is not actually serving it.
    let scheme = if server.is_tls() { "https" } else { "http" };
    tracing::info!(%addr, tls = server.is_tls(), "forgedb listening");
    // Printed as well as logged: a JSON log line is not a friendly startup message.
    println!("ForgeDB listening on {scheme}://{addr}  (health: {scheme}://{addr}/health)");
    if !server.is_tls() && !config.server.host.is_loopback() {
        // Loud, because this is the combination that puts tokens and rows on
        // the wire in cleartext for anyone on the path to read.
        println!(
            "WARNING: this address is reachable from the network and TLS is off.              Set server.tls_certificate_path and server.tls_key_path, or put a              reverse proxy in front of ForgeDB."
        );
    }

    let outcome = server.run(shutdown::signal()).await;
    db.close().await;
    outcome?;
    tracing::info!("forgedb stopped");
    Ok(())
}
