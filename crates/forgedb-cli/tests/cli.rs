//! The command-line surface, exercised through the real binary.
//!
//! These run `forgedb` as a subprocess rather than calling the handlers, for
//! two reasons: the exit code is part of the contract, and a command that
//! parses its own arguments wrongly cannot be caught any other way.
//!
//! `reset` is the reason this file exists. It deletes data, so every guard on
//! it — the confirmation, the backup, the refusal on a file ForgeDB did not
//! create — is tested rather than trusted.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

/// The binary under test, built by cargo for this integration test.
const FORGEDB: &str = env!("CARGO_BIN_EXE_forgedb");

/// Runs `forgedb` in `directory` and returns the outcome.
fn run(directory: &Path, args: &[&str]) -> Output {
    Command::new(FORGEDB)
        .current_dir(directory)
        .args(args)
        // The CLI reads secrets from the environment; clearing them keeps the
        // tests independent of whoever's shell started them.
        .env_remove("FORGEDB_JWT_SECRET")
        .env_remove("FORGEDB_SERVICE_ROLE_KEY")
        .env_remove("FORGEDB_CONFIG")
        .output()
        .expect("run forgedb")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A project created by `forgedb init`, with its migrations applied.
///
/// Migrations are applied by opening the database directly rather than by
/// starting a server, so the tests need no ports and no shutdown handling.
async fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["init", "--no-secrets"]);
    assert!(output.status.success(), "{}", stderr(&output));

    let config = forgedb_core::config::Config::load(&dir.path().join("forgedb.toml")).unwrap();
    let database = forgedb_db::Database::open(&forgedb_core::config::DatabaseConfig {
        path: dir.path().join(&config.database.path),
        ..config.database.clone()
    })
    .await
    .unwrap();
    forgedb_rest::prepare(&database, &config.auth, |_| None)
        .await
        .unwrap();
    database
        .migrate_from_dir(&dir.path().join(&config.database.migrations_path))
        .await
        .unwrap();
    database.close().await;
    dir
}

#[test]
fn init_writes_a_project_that_the_config_loader_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["init", "--no-secrets"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(dir.path().join("forgedb.toml").is_file());
    assert!(dir.path().join("migrations/0001_example.sql").is_file());

    // `init` parses what it wrote; this asserts the same thing independently.
    forgedb_core::config::Config::load(&dir.path().join("forgedb.toml"))
        .expect("the generated config must load");
}

#[test]
fn init_does_not_overwrite_without_force() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "--no-secrets"]);
    std::fs::write(dir.path().join("forgedb.toml"), "# mine\n").unwrap();

    let output = run(dir.path(), &["init", "--no-secrets"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("kept"), "{}", stdout(&output));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("forgedb.toml")).unwrap(),
        "# mine\n",
        "an existing file must survive",
    );

    let forced = run(dir.path(), &["init", "--no-secrets", "--force"]);
    assert!(forced.status.success(), "{}", stderr(&forced));
    assert_ne!(
        std::fs::read_to_string(dir.path().join("forgedb.toml")).unwrap(),
        "# mine\n",
        "--force must overwrite",
    );
}

#[test]
fn init_prints_secrets_it_does_not_store() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["init"]);
    let printed = stdout(&output);

    assert!(printed.contains("FORGEDB_JWT_SECRET="), "{printed}");
    assert!(printed.contains("FORGEDB_SERVICE_ROLE_KEY="), "{printed}");

    // The generated secret must not reach any file. Reading them back out of
    // the printed text and searching the project is the only honest check.
    let secret = printed
        .split("FORGEDB_JWT_SECRET=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("a secret was printed")
        .to_owned();
    assert!(
        secret.len() >= 32,
        "a short secret is not a secret: {secret}"
    );

    let config = std::fs::read_to_string(dir.path().join("forgedb.toml")).unwrap();
    let migration =
        std::fs::read_to_string(dir.path().join("migrations/0001_example.sql")).unwrap();
    assert!(
        !config.contains(&secret),
        "the config file carries a secret"
    );
    assert!(
        !migration.contains(&secret),
        "the migration carries a secret"
    );

    // Two runs must not produce the same key.
    let second = stdout(&run(dir.path(), &["init", "--force"]));
    assert!(
        !second.contains(&secret),
        "secrets must not be deterministic"
    );
}

#[tokio::test]
async fn status_reports_pending_migrations_before_the_database_exists() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "--no-secrets"]);

    let output = run(dir.path(), &["status"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("PENDING"), "{printed}");
    assert!(printed.contains("not created yet"), "{printed}");

    // And `status` must not have created it as a side effect.
    assert!(
        !dir.path().join("forgedb.db").exists(),
        "status must not create the database",
    );
}

#[tokio::test]
async fn status_reports_applied_migrations_and_protected_tables() {
    let dir = project().await;
    let output = run(dir.path(), &["status"]);
    assert!(output.status.success(), "{}", stderr(&output));

    let printed = stdout(&output);
    assert!(printed.contains("applied"), "{printed}");
    assert!(!printed.contains("PENDING"), "{printed}");
    // The example migration enables row-level security on `notes`.
    assert!(printed.contains("notes"), "{printed}");
}

#[tokio::test]
async fn status_says_what_a_browser_is_allowed_not_what_the_file_says() {
    let dir = project().await;

    // A fresh project sends no CORS header at all, and saying "none configured"
    // would leave an operator guessing which of the two that means.
    let printed = stdout(&run(dir.path(), &["status"]));
    assert!(printed.contains("cors"), "{printed}");
    assert!(printed.contains("off"), "{printed}");

    let config = dir.path().join("forgedb.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace(
            "cors_allowed_origins = []",
            r#"cors_allowed_origins = ["https://app.example.com"]"#,
        ),
    )
    .unwrap();
    let printed = stdout(&run(dir.path(), &["status"]));
    assert!(printed.contains("https://app.example.com"), "{printed}");

    // And a policy that would stop `start` is reported as such rather than
    // being listed as if it worked.
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace("https://app.example.com", "https://app.example.com/"),
    )
    .unwrap();
    let output = run(dir.path(), &["status"]);
    let printed = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        printed.contains("INVALID") || printed.contains("cors_allowed_origins"),
        "a malformed origin must be called out: {printed}"
    );
}

#[tokio::test]
async fn status_says_whether_the_port_is_encrypted() {
    let dir = project().await;

    let printed = stdout(&run(dir.path(), &["status"]));
    assert!(printed.contains("tls"), "{printed}");
    assert!(printed.contains("off"), "{printed}");

    let config = dir.path().join("forgedb.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace(
            "cors_allowed_origins = []",
            "cors_allowed_origins = []\ntls_certificate_path = \"cert.pem\"\ntls_key_path = \"key.pem\"",
        ),
    )
    .unwrap();
    let printed = stdout(&run(dir.path(), &["status"]));
    assert!(printed.contains("cert.pem"), "{printed}");
    assert!(printed.contains("key.pem"), "{printed}");

    // Half a configuration is reported as a config that will not start, not
    // as TLS being on.
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("tls_key_path = \"key.pem\"", "")).unwrap();
    let output = run(dir.path(), &["status"]);
    let printed = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        printed.contains("INVALID") || printed.contains("tls_certificate_path"),
        "half a TLS configuration must be called out: {printed}"
    );
}

#[tokio::test]
async fn status_never_prints_a_secret_only_whether_it_is_set() {
    let dir = project().await;
    let output = Command::new(FORGEDB)
        .current_dir(dir.path())
        .arg("status")
        .env("FORGEDB_JWT_SECRET", "super-secret-value-not-for-printing")
        .env("FORGEDB_SERVICE_ROLE_KEY", "another-secret-value")
        .output()
        .unwrap();

    let printed = format!("{}{}", stdout(&output), stderr(&output));
    assert!(printed.contains("set"), "{printed}");
    assert!(
        !printed.contains("super-secret-value-not-for-printing"),
        "status leaked the signing key",
    );
    assert!(
        !printed.contains("another-secret-value"),
        "status leaked the service-role key",
    );
}

#[tokio::test]
async fn status_as_json_parses_and_omits_secret_values() {
    let dir = project().await;
    let output = Command::new(FORGEDB)
        .current_dir(dir.path())
        .args(["status", "--json"])
        .env("FORGEDB_JWT_SECRET", "super-secret-value")
        .output()
        .unwrap();

    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert_eq!(report["secrets"]["FORGEDB_JWT_SECRET"], "set");
    assert!(
        !stdout(&output).contains("super-secret-value"),
        "the JSON report leaked the key",
    );
    assert_eq!(report["database"]["exists"], true);
    assert_eq!(report["server"]["loopback_only"], true);
}

#[tokio::test]
async fn inspect_shows_columns_and_whether_the_table_is_protected() {
    let dir = project().await;
    let output = run(dir.path(), &["inspect"]);
    assert!(output.status.success(), "{}", stderr(&output));

    let printed = stdout(&output);
    assert!(printed.contains("notes"), "{printed}");
    assert!(printed.contains("row-level security ON"), "{printed}");
    assert!(printed.contains("TIMESTAMPTZ"), "{printed}");
}

#[tokio::test]
async fn inspect_names_the_known_tables_when_asked_for_one_that_is_not_there() {
    let dir = project().await;
    let output = run(dir.path(), &["inspect", "nonexistent"]);

    assert!(!output.status.success());
    let message = stderr(&output);
    assert!(message.contains("nonexistent"), "{message}");
    assert!(
        message.contains("notes"),
        "the error must list what does exist: {message}"
    );
}

#[tokio::test]
async fn inspect_as_json_parses() {
    let dir = project().await;
    let output = run(dir.path(), &["inspect", "--json", "--counts"]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");

    let notes = report["tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|table| table["name"] == "notes")
        .expect("notes is present");
    assert_eq!(notes["row_level_security"], true);
    assert_eq!(notes["rows"], 0);
}

#[tokio::test]
async fn inspect_never_shows_forgedbs_own_tables() {
    // The data API cannot see them, so neither may the tool that describes
    // what the data API can see.
    let dir = project().await;
    let printed = stdout(&run(dir.path(), &["inspect"]));
    assert!(!printed.contains("_forgedb_"), "{printed}");
}

#[tokio::test]
async fn reset_refuses_without_a_terminal_and_changes_nothing() {
    let dir = project().await;
    let before = std::fs::metadata(dir.path().join("forgedb.db"))
        .unwrap()
        .len();

    let output = run(dir.path(), &["reset"]);
    assert!(!output.status.success(), "{}", stdout(&output));
    assert!(stderr(&output).contains("--yes"), "{}", stderr(&output));

    assert!(
        dir.path().join("forgedb.db").exists(),
        "the database was deleted"
    );
    assert_eq!(
        std::fs::metadata(dir.path().join("forgedb.db"))
            .unwrap()
            .len(),
        before,
    );
}

#[tokio::test]
async fn reset_with_yes_backs_up_then_rebuilds() {
    let dir = project().await;

    // A row, so "rebuilt" means something observable.
    let config = forgedb_core::config::Config::load(&dir.path().join("forgedb.toml")).unwrap();
    let db_config = forgedb_core::config::DatabaseConfig {
        path: dir.path().join(&config.database.path),
        ..config.database.clone()
    };
    let database = forgedb_db::Database::open(&db_config).await.unwrap();
    database
        .execute(
            "INSERT INTO notes (id, owner, title) VALUES \
             ('11111111-1111-4111-8111-111111111111', \
              '22222222-2222-4222-8222-222222222222', 'keep me')",
            Vec::new(),
        )
        .await
        .unwrap();
    database.close().await;

    let output = run(dir.path(), &["reset", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("Backed up to"), "{printed}");
    assert!(printed.contains("Rebuilt"), "{printed}");

    // The backup exists and still holds the row; the live database does not.
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.contains(".backup-"))
        .expect("a backup was written");
    assert!(dir.path().join(&backup).is_file());

    let database = forgedb_db::Database::open(&db_config).await.unwrap();
    let rows = database
        .query("SELECT count(*) FROM notes", Vec::new())
        .await
        .unwrap();
    let remaining = rows.first().unwrap().at(0).unwrap().as_integer().unwrap();
    database.close().await;
    assert_eq!(remaining, 0, "reset must empty the database");

    let restored = forgedb_db::Database::open(&forgedb_core::config::DatabaseConfig {
        path: dir.path().join(&backup),
        ..db_config.clone()
    })
    .await
    .unwrap();
    let rows = restored
        .query("SELECT title FROM notes", Vec::new())
        .await
        .unwrap();
    restored.close().await;
    assert_eq!(rows.len(), 1, "the backup must still hold the row");
}

#[tokio::test]
async fn reset_refuses_a_file_forgedb_did_not_create() {
    // A mistyped --config must not be able to delete something else.
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "--no-secrets"]);

    let stranger = dir.path().join("important.db");
    std::fs::write(&stranger, "not a database, just a file someone cares about").unwrap();
    std::fs::write(
        dir.path().join("other.toml"),
        format!(
            "[database]\npath = {:?}\n",
            stranger.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let output = run(dir.path(), &["--config", "other.toml", "reset", "--yes"]);
    assert!(!output.status.success(), "{}", stdout(&output));
    assert!(
        stranger.exists(),
        "a file that is not a ForgeDB database must survive",
    );
    assert_eq!(
        std::fs::read_to_string(&stranger).unwrap(),
        "not a database, just a file someone cares about",
    );
}

#[tokio::test]
async fn reset_without_a_database_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "--no-secrets"]);

    let output = run(dir.path(), &["reset", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    // Nothing to delete, but the migrations still run, so the project is ready.
    assert!(dir.path().join("forgedb.db").exists());
}

#[test]
fn the_generated_project_starts_without_a_schema_complaint() {
    // The example migration must not trip the schema guard it warns about.
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "--no-secrets"]);

    let migration =
        std::fs::read_to_string(dir.path().join("migrations/0001_example.sql")).unwrap();
    assert!(
        !migration.contains("DEFAULT CURRENT_TIMESTAMP"),
        "the template must use the spelling ForgeDB can store",
    );
    assert!(migration.contains("strftime"), "{migration}");
}

/// A killed server loses nothing that it acknowledged.
///
/// This is the only test in the suite that is a real crash: the process is
/// terminated outright, with no signal handler, no graceful shutdown and no
/// checkpoint. Every row the server answered `201` to must be in the file
/// afterwards, because that is what `201` promised.
#[tokio::test]
async fn a_killed_server_keeps_every_row_it_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["init", "--no-secrets"]);
    assert!(output.status.success(), "{}", stderr(&output));

    // A table of our own: the example's `notes` is protected by policy, and
    // this test is about durability, not authorization.
    std::fs::write(
        dir.path().join("migrations/0002_durability.sql"),
        "CREATE TABLE acknowledged (id INTEGER PRIMARY KEY, body TEXT NOT NULL);",
    )
    .unwrap();

    let port = free_port();
    let mut server = Command::new(FORGEDB)
        .current_dir(dir.path())
        .args(["start", "--port", &port.to_string()])
        .env_remove("FORGEDB_JWT_SECRET")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start the server");

    let base = format!("127.0.0.1:{port}");
    wait_until_healthy(&base).await;

    // Write rows and count only the ones the server actually acknowledged.
    let mut acknowledged = 0;
    for id in 1..=100 {
        let body = format!("{{\"id\":{id},\"body\":\"row {id}\"}}");
        if post(&base, "/rest/v1/acknowledged", &body).await == Some(201) {
            acknowledged += 1;
        }
    }
    assert!(
        acknowledged > 0,
        "nothing was written, so nothing is proven"
    );

    // Kill, rather than ask: no shutdown path runs.
    server.kill().expect("kill the server");
    server.wait().expect("reap the server");

    // Reopen the file directly and count.
    let config = forgedb_core::config::Config::load(&dir.path().join("forgedb.toml")).unwrap();
    let database = forgedb_db::Database::open(&forgedb_core::config::DatabaseConfig {
        path: dir.path().join(&config.database.path),
        ..config.database.clone()
    })
    .await
    .unwrap();
    let rows = database
        .query("SELECT count(*) FROM acknowledged", Vec::new())
        .await
        .unwrap();
    let survived = rows.first().unwrap().at(0).unwrap().as_integer().unwrap();
    database.close().await;

    assert_eq!(
        survived, acknowledged,
        "the server acknowledged {acknowledged} row(s) and {survived} survived the kill",
    );
}

/// A port nothing is listening on.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let port = listener.local_addr().expect("read the port").port();
    drop(listener);
    port
}

/// Waits for `/health` to answer, or gives up with a useful message.
async fn wait_until_healthy(base: &str) {
    for _ in 0..100 {
        if get(base, "/health").await.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the server never became healthy at {base}");
}

/// A minimal HTTP/1.1 GET, returning the status code.
async fn get(base: &str, path: &str) -> Option<u16> {
    send(
        base,
        &format!("GET {path} HTTP/1.1\r\nHost: {base}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

/// A minimal HTTP/1.1 POST, returning the status code.
async fn post(base: &str, path: &str, body: &str) -> Option<u16> {
    send(
        base,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: {base}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        ),
    )
    .await
}

async fn send(base: &str, request: &str) -> Option<u16> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut stream = tokio::net::TcpStream::connect(base).await.ok()?;
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await.ok()?;
    response
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// The template `init` writes and the documented example stay in step.
///
/// `forgedb.toml` at the repository root is what the README points at; the
/// copy under `src/templates/` is what `init` writes. Two files that are
/// supposed to be the same thing drift silently, so this notices.
#[test]
fn the_config_template_matches_the_documented_example() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("forgedb.toml");
    let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/templates/forgedb.toml");

    let documented = std::fs::read_to_string(&root).expect("the repository's forgedb.toml");
    let written = std::fs::read_to_string(&template).expect("the init template");

    assert_eq!(
        documented.replace("\r\n", "\n"),
        written.replace("\r\n", "\n"),
        "forgedb.toml and src/templates/forgedb.toml have drifted apart",
    );
}
