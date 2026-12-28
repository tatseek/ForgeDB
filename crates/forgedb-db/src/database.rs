//! Connection lifecycle, pooling and the async boundary over a blocking driver.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use forgedb_core::config::DatabaseConfig;
use rusqlite::Connection;
use tokio::sync::{Mutex, Semaphore};

use crate::error::{DbError, Result};
use crate::row::Rows;
use crate::schema::Schema;
use crate::value::Value;

/// A handle to the embedded database.
///
/// Cloning is cheap: clones share one pool. Dropping the last clone closes the
/// connections.
#[derive(Debug, Clone)]
pub struct Database {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    busy_timeout_ms: u64,
    /// Idle reader connections. Created lazily, up to `reader_permits`.
    readers: Mutex<Vec<Connection>>,
    /// Bounds the number of reader connections in existence.
    reader_permits: Arc<Semaphore>,
    /// The single writer connection. `None` while a write is in flight.
    writer: Mutex<Option<Connection>>,
}

impl Database {
    /// Opens (creating if absent) the configured database file.
    ///
    /// Parent directories are created, pragmas are applied to every connection,
    /// and the writer connection is established eagerly so that a bad path or a
    /// corrupt file fails at startup rather than on the first request.
    pub async fn open(config: &DatabaseConfig) -> Result<Self> {
        let path = config.path.clone();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|source| DbError::Open {
                path: path.clone(),
                source: rusqlite::Error::ToSqlConversionFailure(Box::new(source)),
            })?;
        }

        let busy_timeout_ms = config.busy_timeout_ms;
        let writer_path = path.clone();
        let writer =
            tokio::task::spawn_blocking(move || open_connection(&writer_path, busy_timeout_ms))
                .await
                .map_err(|_| DbError::TaskFailed)??;

        Ok(Self {
            inner: Arc::new(Inner {
                path,
                busy_timeout_ms,
                readers: Mutex::new(Vec::new()),
                reader_permits: Arc::new(Semaphore::new(config.max_readers)),
                writer: Mutex::new(Some(writer)),
            }),
        })
    }

    /// The database file this handle is attached to.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Runs `work` on a reader connection, off the async runtime.
    ///
    /// Private: handing a `Connection` to callers outside this crate would let
    /// them block a runtime worker.
    pub(crate) async fn with_reader<F, T>(&self, work: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let permit = Arc::clone(&self.inner.reader_permits)
            .acquire_owned()
            .await
            .map_err(|_| DbError::Closed)?;

        // A permit guarantees capacity, not an existing connection: readers are
        // created lazily, and one may have been lost to a panicking task.
        let pooled = self.inner.readers.lock().await.pop();
        let connection = match pooled {
            Some(connection) => connection,
            None => {
                let path = self.inner.path.clone();
                let timeout = self.inner.busy_timeout_ms;
                tokio::task::spawn_blocking(move || open_connection(&path, timeout))
                    .await
                    .map_err(|_| DbError::TaskFailed)??
            }
        };

        let (outcome, connection) =
            tokio::task::spawn_blocking(move || (work(&connection), connection))
                .await
                .map_err(|_| DbError::TaskFailed)?;

        self.inner.readers.lock().await.push(connection);
        drop(permit);
        outcome
    }

    /// Runs `work` on the single writer connection, off the async runtime.
    ///
    /// Holding the mutex for the whole call serialises ForgeDB's own writes, so
    /// they queue instead of competing for SQLite's write lock.
    pub(crate) async fn with_writer<F, T>(&self, work: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let mut guard = self.inner.writer.lock().await;
        let mut connection = guard.take().ok_or(DbError::Closed)?;

        let joined = tokio::task::spawn_blocking(move || {
            let outcome = work(&mut connection);
            (outcome, connection)
        })
        .await;

        match joined {
            Ok((outcome, connection)) => {
                *guard = Some(connection);
                outcome
            }
            // The writer connection went down with the task. Reopen so the
            // database does not become permanently unwritable.
            Err(_) => {
                let path = self.inner.path.clone();
                let timeout = self.inner.busy_timeout_ms;
                if let Ok(Ok(fresh)) =
                    tokio::task::spawn_blocking(move || open_connection(&path, timeout)).await
                {
                    *guard = Some(fresh);
                }
                Err(DbError::TaskFailed)
            }
        }
    }

    /// Runs a read-only query and collects the result.
    pub async fn query(&self, sql: impl Into<String>, params: Vec<Value>) -> Result<Rows> {
        let sql = sql.into();
        self.with_reader(move |connection| collect(connection, &sql, &params))
            .await
    }

    /// Executes a statement and returns the number of rows it changed.
    pub async fn execute(&self, sql: impl Into<String>, params: Vec<Value>) -> Result<u64> {
        let sql = sql.into();
        self.with_writer(move |connection| {
            let mut statement = connection.prepare(&sql).map_err(DbError::from_driver)?;
            let changed = statement
                .execute(rusqlite::params_from_iter(params.iter()))
                .map_err(DbError::from_driver)?;
            Ok(changed as u64)
        })
        .await
    }

    /// Executes a statement with a `RETURNING` clause and collects the rows.
    ///
    /// Runs on the writer connection, so the mutation and the read of its
    /// result are one statement and cannot interleave with another write.
    pub async fn execute_returning(
        &self,
        sql: impl Into<String>,
        params: Vec<Value>,
    ) -> Result<Rows> {
        let sql = sql.into();
        self.with_writer(move |connection| collect(connection, &sql, &params))
            .await
    }

    /// Runs `work` inside a transaction, committing on `Ok` and rolling back on
    /// `Err` or panic.
    pub async fn transaction<F, T>(&self, work: F) -> Result<T>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.with_writer(move |connection| {
            let raw = connection.transaction().map_err(DbError::from_driver)?;
            let transaction = Transaction { raw: &raw };
            match work(&transaction) {
                Ok(value) => {
                    raw.commit().map_err(DbError::from_driver)?;
                    Ok(value)
                }
                Err(error) => {
                    // An explicit rollback reports its own failure; dropping
                    // would roll back silently.
                    raw.rollback().map_err(DbError::from_driver)?;
                    Err(error)
                }
            }
        })
        .await
    }

    /// Reads the current user schema.
    pub async fn schema(&self) -> Result<Schema> {
        self.with_reader(Schema::read).await
    }

    /// Verifies the database answers a trivial query.
    pub async fn ping(&self) -> Result<()> {
        self.query("SELECT 1", Vec::new()).await.map(|_| ())
    }

    /// Closes pooled connections.
    ///
    /// Dropping the last handle does the same; this exists so shutdown can wait
    /// for it and report failure.
    pub async fn close(&self) {
        self.inner.readers.lock().await.clear();
        let taken = self.inner.writer.lock().await.take();
        drop(taken);
    }
}

/// A transaction scope handed to [`Database::transaction`].
///
/// Borrows the driver transaction rather than owning it, so the closure cannot
/// commit, roll back, or retain it beyond the call.
#[derive(Debug)]
pub struct Transaction<'conn> {
    raw: &'conn rusqlite::Transaction<'conn>,
}

impl Transaction<'_> {
    /// Executes a statement inside the transaction.
    pub fn execute(&self, sql: &str, params: &[Value]) -> Result<u64> {
        let mut statement = self.raw.prepare(sql).map_err(DbError::from_driver)?;
        let changed = statement
            .execute(rusqlite::params_from_iter(params.iter()))
            .map_err(DbError::from_driver)?;
        Ok(changed as u64)
    }

    /// Runs a query inside the transaction.
    pub fn query(&self, sql: &str, params: &[Value]) -> Result<Rows> {
        collect(self.raw, sql, params)
    }

    /// The rowid assigned by the most recent insert on this connection.
    pub fn last_insert_rowid(&self) -> i64 {
        self.raw.last_insert_rowid()
    }
}

/// Opens one connection and applies ForgeDB's pragmas.
///
/// Every connection gets the same configuration; a connection that skipped
/// `foreign_keys` would silently accept rows the others reject.
fn open_connection(path: &Path, busy_timeout_ms: u64) -> Result<Connection> {
    let connection = Connection::open(path).map_err(|source| DbError::Open {
        path: path.to_path_buf(),
        source,
    })?;

    let configure = |connection: &Connection| -> rusqlite::Result<()> {
        // WAL lets readers proceed during a write; it persists on the file.
        connection.pragma_update(None, "journal_mode", "WAL")?;
        // Off by default in SQLite, for backwards compatibility.
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.busy_timeout(std::time::Duration::from_millis(busy_timeout_ms))?;
        // SQLite's LIKE ignores ASCII case by default; PostgreSQL's does not.
        // Without this, `like` and `ilike` would be the same operator.
        connection.pragma_update(None, "case_sensitive_like", true)?;
        // NORMAL is the documented companion to WAL: durable across process
        // crashes, and only at risk of losing the most recent commits if the
        // host loses power.
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(())
    };

    configure(&connection).map_err(|source| DbError::Open {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(connection)
}

/// Runs a query and materialises the result set.
fn collect(connection: &Connection, sql: &str, params: &[Value]) -> Result<Rows> {
    let mut statement = connection.prepare(sql).map_err(DbError::from_driver)?;
    let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();

    let mut raw_rows = statement
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(DbError::from_driver)?;

    let mut rows = Vec::new();
    while let Some(raw) = raw_rows.next().map_err(DbError::from_driver)? {
        let mut values = Vec::with_capacity(columns.len());
        for (index, name) in columns.iter().enumerate() {
            let raw_value = raw.get_ref(index).map_err(DbError::from_driver)?;
            values.push(Value::from_column(raw_value, name)?);
        }
        rows.push(values);
    }

    Ok(Rows::new(columns, rows))
}
