//! Migration from ForgeDB's embedded database to PostgreSQL.
//!
//! The project's claim is a *validated* path to PostgreSQL, not a plausible
//! one. That word is what this crate has to earn, and it shapes three
//! decisions.
//!
//! # Nothing is guessed
//!
//! Anything the model cannot represent exactly — a trigger, a view, a `CHECK`
//! expression, a generated column, a collation, a type with no mapping — is
//! recorded as [`model::Unsupported`] and the migration **refuses to run**
//! unless the operator says otherwise. Migrating what fits and mentioning the
//! rest afterwards produces a target that looks complete and is not.
//!
//! Mappings that succeed but change something — `VARCHAR(80)` losing its
//! limit, `INT` widening to `BIGINT` — are recorded as [`model::Note`]s rather
//! than passing silently.
//!
//! # Nothing lands unverified
//!
//! Schema, data, constraints, indexes and verification all happen inside one
//! PostgreSQL transaction. Every row is read back out of both databases,
//! rendered through a form chosen to be byte-identical across the two engines,
//! and compared by digest. A mismatch rolls the whole thing back, so a failed
//! migration leaves an empty target rather than a half-populated one.
//!
//! See [`verify`] for why floats are compared as IEEE-754 bits and why tables
//! without a primary key get an order-independent digest.
//!
//! # The engine-neutral model is the seam
//!
//! [`introspect`] reads SQLite into [`model::SchemaModel`]; [`ddl`] writes
//! PostgreSQL out of it. Neither engine appears in the model. A third engine
//! would add one reader and one writer.
//!
//! # Running one
//!
//! ```no_run
//! # async fn example(database: &forgedb_db::Database) -> forgedb_migrate::Result<()> {
//! let options = forgedb_migrate::Options::default();
//! let report = forgedb_migrate::migrate(database, "postgres://localhost/app", &options).await?;
//! print!("{}", report.render());
//! # Ok(())
//! # }
//! ```
//!
//! The source must not be written to while a migration runs. Verification
//! would catch the drift as a mismatch rather than reporting success, but a
//! migration is not a backup.

pub mod ddl;
pub mod error;
pub mod introspect;
pub mod model;
pub mod pgtype;
pub mod report;
pub mod run;
pub mod target;
pub mod tls;
pub mod transfer;
pub mod value;
pub mod verify;

pub use error::{MigrateError, Result};
pub use model::SchemaModel;
pub use report::Report;
pub use run::{Options, migrate};
pub use target::Target;
pub use tls::{TargetTls, TargetTlsError};
