//! The `forgedb` binary.
//!
//! Command handlers orchestrate services and must stay free of business logic.
//! Only commands backed by working functionality are exposed.

mod init;
mod inspect;
mod migrate;
mod reset;
mod shutdown;
mod start;
mod status;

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
    /// Create a new project: config, migrations directory, first migration.
    Init(init::InitArgs),

    /// Run the ForgeDB HTTP server in the foreground.
    Start(start::StartArgs),

    /// Show configuration, database and migration state.
    Status(status::StatusArgs),

    /// Print the schema as the data API sees it.
    Inspect(inspect::InspectArgs),

    /// Delete the database and rebuild it from the migrations.
    Reset(reset::ResetArgs),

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

    // `init` creates the project, so it must not require one. Everything else
    // loads the config first; a missing file means built-in defaults.
    if let Command::Init(args) = cli.command {
        return init::run(args);
    }

    let config = Config::load(&cli.config)?;
    forgedb_core::telemetry::init(&config.log)?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match cli.command {
        Command::Init(_) => unreachable!("handled before the config is loaded"),
        Command::Start(args) => runtime.block_on(start::run(config, args))?,
        Command::Status(args) => {
            runtime.block_on(status::run(config, &cli.config, args))?;
        }
        Command::Inspect(args) => runtime.block_on(inspect::run(config, args))?,
        Command::Reset(args) => runtime.block_on(reset::run(config, args))?,
        Command::Migrate(MigrateTarget::Postgres(args)) => {
            runtime.block_on(migrate::run(config, args))?;
        }
    }
    Ok(())
}
