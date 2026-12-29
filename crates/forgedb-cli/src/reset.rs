//! The `forgedb reset` command.
//!
//! Throws the database away and rebuilds it from the migrations. This is the
//! most destructive thing ForgeDB can be asked to do, so it is the command
//! with the most friction:
//!
//! - it refuses unless the operator confirms, by typing the file name or
//!   passing `--yes`;
//! - it refuses outright on a file that is not a ForgeDB database, so a
//!   mistyped `--config` cannot delete something else;
//! - it **backs the file up first**, and says where, unless told not to;
//! - it never runs against a database it did not just verify.
//!
//! `--yes` exists for scripts. It is not the default, and the backup still
//! happens, because the common case for losing data is a script that was
//! right last week.

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

use clap::Args;
use forgedb_core::config::Config;
use forgedb_db::Database;

/// Flags accepted by `forgedb reset`.
#[derive(Debug, Args)]
pub struct ResetArgs {
    /// Skip the confirmation prompt. For scripts.
    #[arg(long)]
    yes: bool,

    /// Do not back the database up first.
    #[arg(long)]
    no_backup: bool,

    /// Delete the database without re-applying migrations.
    #[arg(long)]
    no_migrate: bool,
}

/// Backs up, deletes and rebuilds the database.
pub async fn run(config: Config, args: ResetArgs) -> Result<(), Box<dyn std::error::Error>> {
    let path = &config.database.path;

    if !path.exists() {
        println!("No database at {}; nothing to reset.", path.display());
        if args.no_migrate {
            return Ok(());
        }
        return rebuild(&config).await;
    }

    // A mistyped --config must not be able to delete an unrelated file. This
    // opens the file and asks it what it is; anything that is not a readable
    // SQLite database with ForgeDB's migration ledger is refused.
    let summary = identify(&config).await?;

    println!("About to reset {}", path.display());
    println!("  {summary}");
    if args.no_backup {
        println!("  --no-backup: the data will NOT be recoverable");
    }
    println!();

    confirm(path, args.yes)?;

    let backup = if args.no_backup {
        None
    } else {
        Some(back_up(path)?)
    };

    remove_database(path)?;
    if let Some(backup) = &backup {
        println!("Backed up to {}", backup.display());
    }
    println!("Deleted {}", path.display());

    if args.no_migrate {
        println!("--no-migrate: the database will be recreated on the next start.");
        return Ok(());
    }
    rebuild(&config).await
}

/// Describes the database, and refuses anything that is not one of ForgeDB's.
async fn identify(config: &Config) -> Result<String, Box<dyn std::error::Error>> {
    let db = Database::open(&config.database).await.map_err(|error| {
        format!(
            "{} could not be opened as a database, so it will not be deleted: {error}",
            config.database.path.display()
        )
    })?;

    let applied = db.applied_migrations().await;
    let schema = db.schema().await;
    db.close().await;

    let applied = applied.map_err(|_| {
        format!(
            "{} is a database, but has no ForgeDB migration ledger. Refusing to \
             delete a file ForgeDB did not create.",
            config.database.path.display()
        )
    })?;

    let tables = schema.map(|schema| schema.len()).unwrap_or(0);
    let size = std::fs::metadata(&config.database.path)
        .map(|meta| meta.len())
        .unwrap_or(0);

    Ok(format!(
        "{tables} table(s), {} migration(s) applied, {size} byte(s)",
        applied.len()
    ))
}

/// Requires the operator to type the file name, unless `--yes` was passed.
fn confirm(path: &Path, yes: bool) -> Result<(), Box<dyn std::error::Error>> {
    if yes {
        println!("--yes: proceeding without confirmation.");
        return Ok(());
    }

    // Without a terminal there is nobody to ask, and assuming consent is how
    // a CI job deletes a developer's database.
    if !std::io::stdin().is_terminal() {
        return Err(
            "reset needs confirmation and stdin is not a terminal; pass --yes to \
             proceed in a script"
                .into(),
        );
    }

    let expected = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    print!("Type `{expected}` to confirm, or anything else to abort: ");
    std::io::stdout().flush()?;

    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;

    if answer.trim() != expected {
        return Err("aborted; nothing was changed".into());
    }
    Ok(())
}

/// Copies the database beside itself, with a timestamp.
///
/// The WAL and shared-memory files are copied too when present: a database
/// restored without its WAL loses every write since the last checkpoint, which
/// is exactly the data an operator most wants back.
fn back_up(path: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);

    let mut target = path.as_os_str().to_os_string();
    target.push(format!(".backup-{stamp}"));
    let target = PathBuf::from(target);

    std::fs::copy(path, &target)?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = sidecar(path, suffix);
        if sidecar.exists() {
            let mut beside = target.as_os_str().to_os_string();
            beside.push(suffix);
            std::fs::copy(&sidecar, PathBuf::from(beside))?;
        }
    }
    Ok(target)
}

/// Deletes the database and its WAL sidecars.
fn remove_database(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = sidecar(path, suffix);
        if sidecar.exists() {
            std::fs::remove_file(sidecar)?;
        }
    }
    Ok(())
}

/// `foo.db` + `-wal` → `foo.db-wal`, which is what SQLite names them.
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Recreates the database and applies every migration.
async fn rebuild(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let db = Database::open(&config.database).await?;

    // Same order as `start`: ForgeDB's own tables first, because a project's
    // migrations may declare policies that live in them.
    forgedb_rest::prepare(&db, &config.auth, |key| std::env::var(key).ok()).await?;

    let report = db.migrate_from_dir(&config.database.migrations_path).await;
    db.close().await;
    let report = report?;

    println!(
        "Rebuilt {} and applied {} migration(s).",
        config.database.path.display(),
        report.applied.len(),
    );
    Ok(())
}
