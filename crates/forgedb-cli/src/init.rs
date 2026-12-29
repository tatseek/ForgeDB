//! The `forgedb init` command.
//!
//! Writes a project a developer can run immediately: a commented config file,
//! a migrations directory with a first migration in it, and — printed, never
//! written — the two secrets ForgeDB reads from the environment.
//!
//! The secrets are generated here rather than left to the operator because the
//! alternative is a project that starts with a warning and signs everyone out
//! on every restart. They are printed and not stored: this file is meant to be
//! committed, and `forgedb.toml` has no field for a secret ([ADR-0001]).
//!
//! [ADR-0001]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

use std::path::{Path, PathBuf};

use clap::Args;
use forgedb_core::config::Config;

/// Flags accepted by `forgedb init`.
#[derive(Debug, Args)]
pub struct InitArgs {
    /// Directory to initialise. Created if it does not exist.
    #[arg(default_value = ".")]
    directory: PathBuf,

    /// Overwrite files that already exist.
    #[arg(long)]
    force: bool,

    /// Do not generate or print secrets.
    #[arg(long)]
    no_secrets: bool,

    /// Do not write the example migration.
    #[arg(long)]
    no_example: bool,
}

/// The config file written into a new project.
const CONFIG_TEMPLATE: &str = include_str!("templates/forgedb.toml");

/// The example migration written into a new project.
const EXAMPLE_MIGRATION: &str = include_str!("templates/0001_example.sql");

/// Creates the project files, then prints what to do next.
///
/// Takes no `Config`: a project being initialised does not have one yet, and
/// loading defaults here would hide the fact.
pub fn run(args: InitArgs) -> Result<(), Box<dyn std::error::Error>> {
    let root = &args.directory;
    std::fs::create_dir_all(root)?;

    let config_path = root.join(forgedb_core::config::DEFAULT_CONFIG_FILE);
    let migrations = root.join("migrations");
    let example = migrations.join("0001_example.sql");

    let mut written = Vec::new();
    let mut kept = Vec::new();

    write_file(
        &config_path,
        CONFIG_TEMPLATE,
        args.force,
        &mut written,
        &mut kept,
    )?;
    std::fs::create_dir_all(&migrations)?;
    if !args.no_example {
        write_file(
            &example,
            EXAMPLE_MIGRATION,
            args.force,
            &mut written,
            &mut kept,
        )?;
    }

    for path in &written {
        println!("created  {}", path.display());
    }
    for path in &kept {
        println!(
            "kept     {} (already present; --force to overwrite)",
            path.display()
        );
    }

    // Parse what was just written. An init that produces a project the loader
    // rejects is worse than no init at all, and this costs one read.
    let config = Config::load(&config_path)?;
    println!(
        "\nDatabase {} will be created on first start.",
        root.join(&config.database.path).display()
    );

    if !args.no_secrets {
        print_secrets();
    }

    println!("\nNext:");
    if root != Path::new(".") {
        println!("    cd {}", root.display());
    }
    println!("    forgedb start");
    println!(
        "    curl http://{}:{}/health",
        config.server.host, config.server.port
    );

    Ok(())
}

/// Writes `contents` unless the file exists and `force` is not set.
fn write_file(
    path: &Path,
    contents: &str,
    force: bool,
    written: &mut Vec<PathBuf>,
    kept: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    if path.exists() && !force {
        kept.push(path.to_path_buf());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)?;
    written.push(path.to_path_buf());
    Ok(())
}

/// Generates and prints the two environment-only secrets.
///
/// Printed to stdout so the operator can redirect them into whatever holds
/// their environment. They are not written to disk and cannot be recovered
/// afterwards: generating a new signing key signs everyone out, which is said
/// plainly rather than discovered.
fn print_secrets() {
    let jwt = forgedb_auth::ids::opaque_secret();
    let service_role = forgedb_auth::ids::opaque_secret();

    println!("\nSecrets — ForgeDB reads these from the environment, never from a file.");
    println!("They are shown once and stored nowhere. Save them now.\n");
    println!("    export {}={jwt}", forgedb_auth::JWT_SECRET_ENV);
    println!(
        "    export {}={service_role}",
        forgedb_auth::SERVICE_ROLE_ENV
    );
    println!(
        "\n  {}  signs access tokens. Replacing it signs every user out.",
        forgedb_auth::JWT_SECRET_ENV
    );
    println!(
        "  {}  bypasses row-level security entirely. Treat it as a root\n  \
         password: never ship it to a browser or a mobile app.",
        forgedb_auth::SERVICE_ROLE_ENV
    );
    println!("\n  Leave them unset and ForgeDB still starts: tokens are signed with an");
    println!("  ephemeral key (everyone is signed out on restart) and the service role");
    println!("  is unavailable. Nothing is silently insecure either way.");
}
