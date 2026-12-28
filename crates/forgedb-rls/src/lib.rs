//! Row-level security.
//!
//! ForgeDB's policy model is deliberately narrower than PostgreSQL's. A policy
//! is a restricted boolean expression over the row's own columns, the
//! authenticated user's id, and their role. It is parsed into a structured form
//! and compiled into a SQL predicate with bound parameters — never spliced into
//! a statement as text.
//!
//! # How enforcement cannot be skipped
//!
//! [`resolve`] returns an [`Access`](forgedb_sql::Access), and every
//! `forgedb_sql::build_*` function requires one. A handler that has not resolved
//! access cannot produce a statement, so adding a route cannot quietly add a way
//! around policy.
//!
//! # Failing closed
//!
//! - A table with RLS enabled and no policy for the command denies everything.
//! - An anonymous caller fails any policy that references `auth.uid()`, because
//!   the comparison is against NULL.
//! - A policy that cannot be parsed denies the request and is logged; it is
//!   never treated as absent.
//! - A policy that cannot be evaluated in memory for `WITH CHECK` denies the
//!   write.

pub mod error;
pub mod identity;
pub mod parse;
pub mod policy;
pub mod store;

pub use error::{PolicyError, Result};
pub use identity::{Identity, Role};
pub use policy::{Command, Policy, PolicySet};
pub use store::{PolicyStore, enable_rls_sql, internal_migrations, policy_sql};

use forgedb_sql::Access;

/// Decides what `identity` may do with `command` on `table`.
///
/// This is the only function that produces an [`Access`] value for a data
/// request, and `forgedb_sql` cannot build a statement without one.
pub fn resolve(policies: &PolicySet, table: &str, command: Command, identity: &Identity) -> Access {
    // The service role exists to run migrations and administrative tasks, and
    // bypasses policy by design. It is a separate credential, never a user
    // session; see docs/DECISIONS.md ADR-0012.
    if identity.role == Role::ServiceRole {
        return Access::Unrestricted;
    }

    if !policies.is_enabled(table) {
        // Matching PostgreSQL: a table without RLS enabled is unrestricted.
        // Enabling it is an explicit act, recorded in a migration.
        return Access::Unrestricted;
    }

    policies.access_for(table, command, identity)
}

/// Decides which row values `identity` may write with `command`.
///
/// Separate from [`resolve`] because an insert or update is gated twice: once
/// on the rows it may touch, and once on the row it leaves behind. The second
/// gate is what stops a caller from writing a row they would not be allowed to
/// read back — setting someone else's `user_id`, for instance.
pub fn resolve_check(
    policies: &PolicySet,
    table: &str,
    command: Command,
    identity: &Identity,
) -> Access {
    if identity.role == Role::ServiceRole {
        return Access::Unrestricted;
    }
    if !policies.is_enabled(table) {
        return Access::Unrestricted;
    }
    policies.check_for(table, command, identity)
}
