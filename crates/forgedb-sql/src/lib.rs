//! Query grammar, type mapping and SQL generation.
//!
//! This crate turns request *parameters* into a typed query, and a typed query
//! into parameterised SQL. It knows nothing about HTTP: everything here is
//! testable from a list of key/value pairs, which is why the grammar can be
//! exercised without constructing a request.
//!
//! # The two rules that make generation safe
//!
//! 1. **Values are always bound.** Every user-supplied value becomes a `?n`
//!    placeholder and a [`forgedb_db::Value`]. No value is ever formatted into
//!    SQL text.
//! 2. **Identifiers are resolved before they are written.** SQL parameters
//!    cannot bind a table or column name, so every identifier is looked up in
//!    the live schema and then quoted. A name absent from the schema never
//!    reaches SQL.

pub mod access;
pub mod ast;
pub mod build;
pub mod error;
mod guard;
pub mod parse;
pub mod types;

pub use access::{Access, Predicate, RowView};
pub use ast::{
    Condition, Direction, Filter, IsOperand, Nulls, Operator, Ordering, Query, Returning, Selection,
};
pub use build::{Statement, build_delete, build_insert, build_select, build_update};
pub use error::QueryError as Error;
pub use error::{QueryError, Result};
pub use guard::{CANONICAL_NOW, SchemaProblem, check_schema};
pub use parse::{MAX_DEPTH, parse_query};
pub use types::{LogicalType, encode_hex, from_json, render_timestamp, to_json};
