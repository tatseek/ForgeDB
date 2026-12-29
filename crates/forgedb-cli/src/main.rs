//! The `forgedb` binary.
//!
//! Command handlers orchestrate services and must stay free of business logic.
//! Only commands backed by working functionality are exposed.

mod migrate;
mod shutdown;
mod start;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use forgedb_core::config::{Config, DEFAULT_CONFIG_FILE};

/// Command-line entry point.
#[derive(Debug, Parser)]
#[command(
    name = "forgedb",
    version,
    about = "A lightweight, self-hostable backend."
)]
struct Cli {
    /// Path to the project config file.
    #[arg(long, short, global = true, default_value = DEFAULT_CONFIG_FILE, env = "FORGEDB_CONFIG")]
    config: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the ForgeDB HTTP server in the foreground.
    Start(start::StartArgs),

    /// Migrate this database to another engine.
    #[command(subcommand)]
    Migrate(MigrateTarget),
}

#[derive(Debug, Subcommand)]
enum MigrateTarget {
    /// Copy the schema and every row into a PostgreSQL database.
    Postgres(migrate::MigrateArgs),
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Telemetry may not be installed yet, so report on stderr directly.
            eprintln!("error: {error}");
            let mut source = std::error::Error::source(&*error);
            while let Some(cause) = source {
                eprintln!("  caused by: {cause}");
                source = cause.source();
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    forgedb_core::telemetry::init(&config.log)?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match cli.command {
        Command::Start(args) => runtime.block_on(start::run(config, args))?,
        Command::Migrate(MigrateTarget::Postgres(args)) => {
            runtime.block_on(migrate::run(config, args))?;
        }
    }
    Ok(())
}
