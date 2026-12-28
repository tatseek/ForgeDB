//! The ForgeDB database layer.
//!
//! This crate owns every connection to the embedded database. Nothing above it
//! sees a `rusqlite` type: callers work with [`Value`], [`Row`] and [`Rows`].
//!
//! # Why the API is async but the driver is not
//!
//! ForgeDB uses `rusqlite`, which is synchronous ([ADR-0002]). Every call here
//! therefore runs inside `tokio::task::spawn_blocking`, and the pool never hands
//! out a raw `Connection`. That is deliberate: a caller holding a `Connection`
//! could block a runtime worker thread, and no amount of review discipline
//! elsewhere would prevent it. The boundary is enforced by the type system
//! rather than by convention.
//!
//! # Concurrency model
//!
//! SQLite in WAL mode permits many concurrent readers but only one writer.
//! Rather than contend for the write lock, the pool holds *one* writer
//! connection behind a mutex and a bounded set of reader connections. Writes
//! queue inside the process instead of failing with `SQLITE_BUSY`; the busy
//! timeout then only has to cover contention with processes outside ForgeDB.
//!
//! [ADR-0002]: https://github.com/tatseek/ForgeDB/blob/main/docs/DECISIONS.md

mod database;
mod error;
mod migrate;
mod row;
mod schema;
mod value;

pub use database::{Database, Transaction};
pub use error::{DbError, Result};
pub use migrate::{AppliedMigration, Migration, MigrationReport};
pub use row::{Row, Rows};
pub use schema::{Column, Schema, Table};
pub use value::Value;
