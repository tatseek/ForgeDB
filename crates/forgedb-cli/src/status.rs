//! The `forgedb status` command.
//!
//! Answers the question an operator actually has: *is this project in the
//! state I think it is?* Configuration in effect, where the database is and
//! how big, which migrations have run, which have not, and whether the
//! environment-only secrets are present.
//!
//! It opens the database read-only in the sense that matters — it applies
//! nothing. A `status` that migrated as a side effect would be a trap.

use std::path::Path;

use clap::Args;
use forgedb_core::config::Config;
use forgedb_db::Database;
use serde_json::json;

/// Flags accepted by `forgedb status`.
#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

/// Reads the project's state and prints it.
pub async fn run(
    config: Config,
    config_path: &Path,
    args: StatusArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let database_exists = config.database.path.exists();
    let size = std::fs::metadata(&config.database.path)
        .ok()
        .map(|meta| meta.len());

    // Migrations on disk, read without applying anything.
    let on_disk = read_migration_names(&config.database.migrations_path);

    let (applied, tables, rls_tables) = if database_exists {
        let db = Database::open(&config.database).await?;
        let applied = db.applied_migrations().await?;
        let schema = db.schema().await?;
        let tables: Vec<String> = schema.table_names().map(str::to_owned).collect();
        let rls = read_protected_tables(&db).await;
        db.close().await;
        (applied, tables, rls)
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let applied_versions: Vec<i64> = applied.iter().map(|entry| entry.version).collect();
    let pending: Vec<&(i64, String)> = on_disk
        .iter()
        .filter(|(version, _)| !applied_versions.contains(version))
        .collect();

    let jwt = secret_state(forgedb_auth::JWT_SECRET_ENV);
    let service_role = secret_state(forgedb_auth::SERVICE_ROLE_ENV);

    if args.json {
        let report = json!({
            "config_file": config_path.display().to_string(),
            "config_file_present": config_path.exists(),
            "server": {
                "host": config.server.host.to_string(),
                "port": config.server.port,
                "loopback_only": config.server.host.is_loopback(),
                "cors_allowed_origins": config.server.cors_allowed_origins,
                "tls": config.server.tls_certificate_path.is_some()
                    && config.server.tls_key_path.is_some(),
                "tls_certificate_path": config.server.tls_certificate_path,
                "tls_key_path": config.server.tls_key_path,
            },
            "database": {
                "path": config.database.path.display().to_string(),
                "exists": database_exists,
                "size_bytes": size,
                "tables": tables,
                "protected_tables": rls_tables,
            },
            "migrations": {
                "directory": config.database.migrations_path.display().to_string(),
                "applied": applied.iter().map(|entry| json!({
                    "version": entry.version,
                    "name": entry.name,
                    "applied_at": entry.applied_at,
                })).collect::<Vec<_>>(),
                "pending": pending.iter().map(|(version, name)| json!({
                    "version": version,
                    "name": name,
                })).collect::<Vec<_>>(),
            },
            // Presence only. The values are secrets and are never printed.
            "secrets": {
                forgedb_auth::JWT_SECRET_ENV: jwt,
                forgedb_auth::SERVICE_ROLE_ENV: service_role,
            },
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("ForgeDB project status");
    println!("======================\n");

    println!("Config");
    println!("------");
    println!(
        "  file          {}{}",
        config_path.display(),
        if config_path.exists() {
            ""
        } else {
            "  (absent; built-in defaults in effect)"
        }
    );
    let tls = forgedb_core::tls::paths(
        config.server.tls_certificate_path.as_deref(),
        config.server.tls_key_path.as_deref(),
    );
    println!(
        "  listen        {}:{}{}",
        config.server.host,
        config.server.port,
        match (config.server.host.is_loopback(), matches!(tls, Ok(Some(_)))) {
            (true, _) => "  (loopback only)",
            (false, true) => "  (reachable from the network)",
            (false, false) => "  (REACHABLE FROM THE NETWORK IN CLEARTEXT — no TLS)",
        }
    );
    println!("  tls           {}", describe_tls(&tls));
    println!(
        "  cors          {}",
        describe_cors(&config.server.cors_allowed_origins)
    );
    println!();

    println!("Database");
    println!("--------");
    println!("  path          {}", config.database.path.display());
    match (database_exists, size) {
        (true, Some(bytes)) => println!("  size          {}", human_size(bytes)),
        (true, None) => println!("  size          unknown"),
        (false, _) => println!("  size          not created yet; `forgedb start` creates it"),
    }
    if database_exists {
        println!("  tables        {}", summarise(&tables));
        println!(
            "  protected     {}",
            if rls_tables.is_empty() {
                "none — row-level security is not enabled on any table".to_owned()
            } else {
                summarise(&rls_tables)
            }
        );
    }
    println!();

    println!("Migrations");
    println!("----------");
    println!(
        "  directory     {}",
        config.database.migrations_path.display()
    );
    if on_disk.is_empty() && applied.is_empty() {
        println!("  none found");
    }
    for entry in &applied {
        println!(
            "  applied       {:>4}  {:<28} {}",
            entry.version, entry.name, entry.applied_at
        );
    }
    for (version, name) in &pending {
        println!("  PENDING       {version:>4}  {name}");
    }
    if !pending.is_empty() {
        println!(
            "\n  {} pending; `forgedb start` applies them.",
            pending.len()
        );
    }
    println!();

    println!("Secrets (environment only; values are never printed)");
    println!("----------------------------------------------------");
    println!("  {:<26} {jwt}", forgedb_auth::JWT_SECRET_ENV);
    println!("  {:<26} {service_role}", forgedb_auth::SERVICE_ROLE_ENV);

    Ok(())
}

/// Whether a secret is set, and nothing about its value.
fn secret_state(variable: &str) -> &'static str {
    match std::env::var(variable) {
        Ok(value) if !value.trim().is_empty() => "set",
        _ => "unset",
    }
}

/// Migration files on disk, as `(version, name)`, without reading their SQL.
///
/// Deliberately tolerant: a malformed filename is skipped here rather than
/// made into an error, because the migration loader reports it properly and
/// `status` should still print everything else it knows.
fn read_migration_names(directory: &Path) -> Vec<(i64, String)> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    let mut found: Vec<(i64, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".sql")?;
            let (version, rest) = stem.split_once('_')?;
            Some((version.parse().ok()?, rest.to_owned()))
        })
        .collect();
    found.sort();
    found
}

/// Tables with row-level security enabled, or an empty list if unreadable.
///
/// Unreadable is the normal case for a database that has never been served:
/// the policy tables are created by the server's internal migrations.
async fn read_protected_tables(db: &Database) -> Vec<String> {
    let Ok(rows) = db
        .query(
            "SELECT table_name FROM _forgedb_rls ORDER BY table_name",
            Vec::new(),
        )
        .await
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            row.at(0)
                .and_then(forgedb_db::Value::as_text)
                .map(str::to_owned)
        })
        .collect()
}

/// Joins names, with a count, so a wide schema does not fill the screen.
/// One line describing transport security.
///
/// Reports what the two config keys resolve to, not whether the files parse:
/// `status` opens nothing, and a certificate it validated here would be a
/// certificate read twice and possibly differently.
fn describe_tls(
    resolved: &Result<Option<forgedb_core::tls::TlsPaths>, forgedb_core::tls::TlsConfigError>,
) -> String {
    match resolved {
        Ok(None) => "off (the server speaks plain HTTP)".to_owned(),
        Ok(Some(paths)) => format!(
            "on  certificate {}  key {}",
            paths.certificate.display(),
            paths.key.display()
        ),
        // `start` would refuse this config; saying so is more use than a count.
        Err(error) => format!("INVALID — the server will not start: {error}"),
    }
}

/// One line describing the cross-origin policy.
///
/// Says what a browser is allowed, not what the file contains, because the two
/// differ in exactly the case that matters: an empty list is not "no origins
/// configured" but "no CORS header is sent at all".
fn describe_cors(origins: &[String]) -> String {
    match forgedb_core::cors::policy(origins) {
        Ok(forgedb_core::cors::CorsPolicy::Disabled) => {
            "off (no CORS header is sent; a browser on another origin is refused)".to_owned()
        }
        Ok(forgedb_core::cors::CorsPolicy::AnyOrigin) => {
            "* — ANY ORIGIN MAY READ ANY RESPONSE THIS SERVER GIVES".to_owned()
        }
        Ok(forgedb_core::cors::CorsPolicy::Origins(allowed)) => summarise(
            &allowed
                .iter()
                .map(|origin| origin.as_str().to_owned())
                .collect::<Vec<_>>(),
        ),
        // `start` would refuse this config; saying so is more use than a count.
        Err(error) => format!("INVALID — the server will not start: {error}"),
    }
}

fn summarise(names: &[String]) -> String {
    const SHOWN: usize = 8;
    if names.is_empty() {
        return "none".to_owned();
    }
    if names.len() <= SHOWN {
        return format!("{} ({})", names.join(", "), names.len());
    }
    format!("{}, … ({} in all)", names[..SHOWN].join(", "), names.len())
}

/// Bytes in the largest unit that leaves a number worth reading.
fn human_size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("MiB", 1 << 20), ("KiB", 1 << 10), ("B", 1)];
    for (unit, scale) in UNITS {
        if bytes >= scale {
            return if scale == 1 {
                format!("{bytes} B")
            } else {
                format!("{:.1} {unit}", bytes as f64 / scale as f64)
            };
        }
    }
    "0 B".to_owned()
}
