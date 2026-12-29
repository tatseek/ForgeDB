//! The ForgeDB HTTP surface.
//!
//! This crate owns routing, request parsing and response formatting. It depends
//! on `forgedb-core` and on the database abstraction — never on a concrete
//! driver, and never on `rusqlite` types.

pub mod auth;
pub mod bootstrap;
pub mod cors;
pub mod data;
pub mod error;
pub mod health;
pub mod identity;
mod prefer;
pub mod ratelimit;
pub mod server;
pub mod state;
pub mod tls;

pub use bootstrap::{BootstrapError, prepare};
pub use error::{ApiError, ErrorBody};
pub use ratelimit::RateLimiter;
pub use server::{ServeError, Server, router};
pub use state::AppState;
pub use tls::TlsError;
