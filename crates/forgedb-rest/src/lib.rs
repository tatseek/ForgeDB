//! The ForgeDB HTTP surface.
//!
//! This crate owns routing, request parsing and response formatting. It depends
//! on `forgedb-core` and, in later milestones, on service interfaces — never on
//! a concrete database driver.

pub mod health;
pub mod server;

pub use server::{ServeError, Server, router};
