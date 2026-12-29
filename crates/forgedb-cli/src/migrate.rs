//! The `forgedb migrate postgres` command.

use std::path::PathBuf;

use clap::Args;
use forgedb_core::config::Config;
use forgedb_db::Database;
use forgedb_migrate::Options;

/// Flags accepted by `forgedb migrate postgres`.
#[derive(Debug, Args)]
pub struct MigrateArgs {
    /// PostgreSQL connection string, e.g. postgres://user:pass@host/db.
    ///
    /// Prefer the environment variable: an argument is visible in the process
    /// list to every other user on the machine.
    #[arg(long, env = "FORGEDB_POSTGRES_URL", hide_env_values = true)]
    url: Option<String>,

    /// Show what would be done, and the DDL, without contacting a target.
    #[arg(long)]
    dry_run: bool,

    /// Create the schema but transfer no rows.
    #[arg(long)]
    schema_only: bool,

    /// Proceed even though some objects cannot be carried across.
    #[arg(long)]
    allow_unsupported: bool,

    /// Skip the row-by-row comparison of the two databases.
    ///
    /// The migration then reports what it did, not that it was correct.
    #[arg(long)]
    no_verify: bool,

    /// Write the full report as JSON to this path.
    #[arg(long, value_name = "PATH")]
    report: Option<PathBuf>,

    /// Write the generated DDL to this path.
    #[arg(long, value_name = "PATH")]
    schema_sql: Option<PathBuf>,

    /// Encrypt the connection, verifying the server against the public roots.
    ///
    /// There is deliberately no "encrypt without verifying" mode: that is the
    /// setting that looks secure and defends against nothing.
    #[arg(long)]
    tls: bool,

    /// Encrypt the connection, verifying the server against this root
    /// certificate instead of the public roots.
    ///
    /// Implies `--tls`. This is how an internal PostgreSQL with a private
    /// certificate authority is reached.
    #[arg(long, value_name = "PATH")]
    tls_root_certificate: Option<PathBuf>,
}

/// Opens the source read-only, migrates it, and prints the report.
pub async fn run(config: Config, args: MigrateArgs) -> Result<(), Box<dyn std::error::Error>> {
    let options = Options {
        allow_unsupported: args.allow_unsupported,
        schema_only: args.schema_only,
        verify: !args.no_verify,
        dry_run: args.dry_run,
        tls: forgedb_migrate::TargetTls::from_flags(args.tls, args.tls_root_certificate.as_deref()),
    };

    let url = match (&args.url, options.dry_run) {
        (Some(url), _) => url.clone(),
        // A dry run contacts nothing, so it needs no credentials.
        (None, true) => String::new(),
        (None, false) => {
            return Err(
                "a target is required: pass --url, or set FORGEDB_POSTGRES_URL"
                    .to_owned()
                    .into(),
            );
        }
    };

    let database = Database::open(&config.database).await?;
    let outcome = forgedb_migrate::migrate(&database, &url, &options).await;
    database.close().await;

    let report = outcome?;
    print!("{}", report.render());

    if let Some(path) = &args.schema_sql {
        std::fs::write(path, &report.schema_sql)?;
        println!("DDL written to {}", path.display());
    }
    if let Some(path) = &args.report {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
        println!("JSON report written to {}", path.display());
    }
    if args.dry_run && args.schema_sql.is_none() {
        println!("Schema that would be applied\n----------------------------\n");
        print!("{}", report.schema_sql);
    }

    if !report.succeeded() && report.applied {
        return Err(
            "the migration completed with problems; see the report above"
                .to_owned()
                .into(),
        );
    }
    Ok(())
}
