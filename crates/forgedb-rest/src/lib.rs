//! The ForgeDB HTTP surface.
//!
//! This crate owns routing, request parsing and response formatting. It depends
//! on `forgedb-core` and on the database abstraction — never on a concrete
//! driver, and never on `rusqlite` types.

pub mod data;
pub mod error;
pub mod health;
mod prefer;
pub mod server;
pub mod state;

pub use error::{ApiError, ErrorBody};
pub use server::{ServeError, Server, router};
pub use state::AppState;
