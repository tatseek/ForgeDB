//! The PostgreSQL end of a migration.
//!
//! A thin wrapper over `tokio_postgres`, for two reasons: the rest of the crate
//! should not have to think about the connection task, and the connection
//! string should exist in exactly one place.
//!
//! The connection string carries a password. It is never logged, never put in
//! an error, and never printed — including on failure. Nothing in this module
//! returns it, and [`Target`] has no `Debug` that could leak it.

use tokio_postgres::{Client, NoTls};

use crate::error::{MigrateError, Result};
use crate::tls::{TargetTls, connector};

/// A connected PostgreSQL target.
pub struct Target {
    client: Client,
    /// The server version, for the report.
    version: String,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately minimal: a `Target` built from a connection string must
        // not be printable back into one.
        formatter
            .debug_struct("Target")
            .field("version", &self.version)
            .finish()
    }
}

impl Target {
    /// Connects over plain TCP, and spawns the connection's background task.
    ///
    /// A migration carries every row of a database over this connection, so a
    /// cleartext one belongs on a loopback or a private network. Use
    /// [`Target::connect_with`] to encrypt it.
    pub async fn connect(url: &str) -> Result<Self> {
        Self::connect_with(url, &TargetTls::Disabled).await
    }

    /// Connects with the given transport security.
    ///
    /// The error never carries the connection string, which holds a password.
    pub async fn connect_with(url: &str, tls: &TargetTls) -> Result<Self> {
        let tls = connector(tls).map_err(|error| MigrateError::Target(error.to_string()))?;

        // Two arms rather than one, because `tokio_postgres::connect` is
        // generic over the connector and the two have different types. The
        // body after each is identical and lives in `spawn_and_identify`.
        match tls {
            Some(tls) => {
                let (client, connection) = tokio_postgres::connect(url, tls).await.map_err(
                    // Rendered here rather than through `From`, so there is no
                    // path by which a parse error echoes the string.
                    |error| MigrateError::Target(format!("could not connect: {error}")),
                )?;
                tokio::spawn(async move {
                    if let Err(error) = connection.await {
                        tracing::error!(%error, "the connection to the target database ended");
                    }
                });
                Self::identify(client).await
            }
            None => {
                let (client, connection) = tokio_postgres::connect(url, NoTls)
                    .await
                    .map_err(|error| MigrateError::Target(format!("could not connect: {error}")))?;
                tokio::spawn(async move {
                    if let Err(error) = connection.await {
                        tracing::error!(%error, "the connection to the target database ended");
                    }
                });
                Self::identify(client).await
            }
        }
    }

    /// Reads the server version, completing the handshake into a `Target`.
    async fn identify(client: Client) -> Result<Self> {
        let version: String = client.query_one("SELECT version()", &[]).await?.get(0);
        Ok(Self { client, version })
    }

    /// The target server's version string.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The underlying client, for statements this wrapper does not cover.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Runs one statement with no parameters.
    pub async fn execute(&self, sql: &str) -> Result<u64> {
        Ok(self.client.execute(sql, &[]).await?)
    }

    /// Runs a script of statements, each separated by a semicolon.
    pub async fn batch(&self, sql: &str) -> Result<()> {
        self.client.batch_execute(sql).await?;
        Ok(())
    }

    /// Whether a table of this name already exists in the target's search path.
    pub async fn has_table(&self, name: &str) -> Result<bool> {
        let row = self
            .client
            .query_one(
                "SELECT to_regclass($1) IS NOT NULL",
                &[&quote_regclass(name)],
            )
            .await?;
        Ok(row.get(0))
    }

    /// Counts the rows of a table.
    pub async fn count(&self, table: &str) -> Result<i64> {
        let sql = format!("SELECT count(*) FROM {}", crate::ddl::quote(table));
        Ok(self.client.query_one(&sql, &[]).await?.get(0))
    }
}

/// Renders a table name for `to_regclass`, which parses its argument as SQL.
fn quote_regclass(name: &str) -> String {
    crate::ddl::quote(name)
}
