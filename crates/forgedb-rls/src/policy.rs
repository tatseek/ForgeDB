//! Policies, and how a set of them becomes a decision.

use std::collections::{BTreeMap, BTreeSet};

use forgedb_sql::{Access, Predicate};

use crate::error::PolicyError;
use crate::identity::Identity;
use crate::parse;

/// The statement kinds a policy can apply to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Command {
    /// `GET`
    Select,
    /// `POST`
    Insert,
    /// `PATCH`
    Update,
    /// `DELETE`
    Delete,
    /// Applies to all four.
    All,
}

impl Command {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Command::Select => "select",
            Command::Insert => "insert",
            Command::Update => "update",
            Command::Delete => "delete",
            Command::All => "all",
        }
    }

    /// Reads a stored command name, case-insensitively.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "select" => Some(Command::Select),
            "insert" => Some(Command::Insert),
            "update" => Some(Command::Update),
            "delete" => Some(Command::Delete),
            "all" => Some(Command::All),
            _ => None,
        }
    }

    /// Whether a policy declared for `self` governs `command`.
    fn governs(self, command: Command) -> bool {
        self == Command::All || self == command
    }

    /// Whether this command writes rows, and so needs a `WITH CHECK` pass.
    pub fn writes_rows(self) -> bool {
        matches!(self, Command::Insert | Command::Update)
    }
}

/// One permissive policy.
///
/// Policies are permissive only: a row is visible if *any* policy allows it.
/// Restrictive policies are a PostgreSQL feature ForgeDB does not implement,
/// and the difference is documented rather than papered over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// The table it applies to.
    pub table: String,
    /// A name, unique per table, used in errors and logs.
    pub name: String,
    /// The statements it governs.
    pub command: Command,
    /// The `USING` expression: which existing rows the policy admits.
    ///
    /// `None` for an insert-only policy, which has nothing to read.
    pub using: Option<String>,
    /// The `WITH CHECK` expression: which new row values the policy admits.
    ///
    /// `None` falls back to `using`, as PostgreSQL does.
    pub check: Option<String>,
}

impl Policy {
    /// The expression governing which rows may be read or targeted.
    fn using_expression(&self) -> Option<&str> {
        self.using.as_deref()
    }

    /// The expression governing the row a write produces.
    fn check_expression(&self) -> Option<&str> {
        self.check.as_deref().or(self.using.as_deref())
    }
}

/// Every policy the server knows about, plus which tables have RLS enabled.
///
/// Built by [`PolicyStore`](crate::PolicyStore) from the database and held for
/// the life of a request batch. It is immutable once built.
#[derive(Debug, Clone, Default)]
pub struct PolicySet {
    enabled: BTreeSet<String>,
    by_table: BTreeMap<String, Vec<Policy>>,
}

impl PolicySet {
    /// Builds a set from the tables with RLS enabled and the policies on them.
    pub fn new(enabled: impl IntoIterator<Item = String>, policies: Vec<Policy>) -> Self {
        let mut by_table: BTreeMap<String, Vec<Policy>> = BTreeMap::new();
        for policy in policies {
            by_table
                .entry(policy.table.clone())
                .or_default()
                .push(policy);
        }
        Self {
            enabled: enabled.into_iter().collect(),
            by_table,
        }
    }

    /// Whether row-level security is switched on for `table`.
    ///
    /// Names match exactly, as everywhere else in ForgeDB.
    pub fn is_enabled(&self, table: &str) -> bool {
        self.enabled.contains(table)
    }

    /// The policies declared on `table`, in storage order.
    pub fn policies_for(&self, table: &str) -> &[Policy] {
        self.by_table.get(table).map_or(&[], Vec::as_slice)
    }

    /// Which existing rows `identity` may read or target with `command`.
    pub fn access_for(&self, table: &str, command: Command, identity: &Identity) -> Access {
        // An insert produces rows rather than selecting them, so there is
        // nothing for a `USING` expression to restrict. Its gate is the
        // `WITH CHECK` pass in [`check_for`].
        if command == Command::Insert {
            return match self.compile(table, command, identity, Policy::check_expression) {
                Access::Denied => Access::Denied,
                // The check happens after the row exists; the statement itself
                // is unconstrained.
                _ => Access::Unrestricted,
            };
        }
        self.compile(table, command, identity, Policy::using_expression)
    }

    /// Which row values `identity` may write with `command`.
    ///
    /// Returns [`Access::Unrestricted`] for commands that write nothing.
    pub fn check_for(&self, table: &str, command: Command, identity: &Identity) -> Access {
        if !command.writes_rows() || !self.is_enabled(table) {
            return Access::Unrestricted;
        }
        self.compile(table, command, identity, Policy::check_expression)
    }

    fn compile(
        &self,
        table: &str,
        command: Command,
        identity: &Identity,
        pick: fn(&Policy) -> Option<&str>,
    ) -> Access {
        let applicable: Vec<&Policy> = self
            .policies_for(table)
            .iter()
            .filter(|policy| policy.command.governs(command))
            .collect();

        if applicable.is_empty() {
            // RLS on and no policy for this command: PostgreSQL denies, and so
            // does ForgeDB. Enabling RLS without writing a policy locks the
            // table, which is the safe direction to be wrong in.
            return Access::Denied;
        }

        let mut alternatives = Vec::with_capacity(applicable.len());
        for policy in applicable {
            let Some(expression) = pick(policy) else {
                // A policy with nothing to say about this command admits
                // nothing through it.
                continue;
            };
            match parse::parse(expression, identity) {
                Ok(predicate) => alternatives.push(predicate),
                Err(reason) => {
                    // A policy we cannot understand is not ignored. The whole
                    // table is denied until it is fixed, so a typo cannot widen
                    // access.
                    let error = PolicyError::Malformed {
                        policy: policy.name.clone(),
                        table: policy.table.clone(),
                        reason,
                    };
                    tracing::error!(error = %error, "denying access: policy is not valid");
                    return Access::Denied;
                }
            }
        }

        match Predicate::Any(alternatives).simplify() {
            Predicate::Always => Access::Unrestricted,
            Predicate::Never => Access::Denied,
            predicate => Access::Restricted(predicate),
        }
    }

    /// Checks every policy against `columns`, the real columns of each table.
    ///
    /// Called once at startup so a policy naming a column that does not exist
    /// is reported loudly, rather than failing one request at a time.
    pub fn validate(&self, columns: &BTreeMap<String, BTreeSet<String>>) -> Vec<PolicyError> {
        // A stand-in caller, so that `auth.uid()` resolves to something and the
        // expression compiles far enough to reveal its column references.
        let probe = Identity::authenticated("00000000-0000-0000-0000-000000000000");
        let mut problems = Vec::new();

        for policies in self.by_table.values() {
            for policy in policies {
                for expression in [policy.using.as_deref(), policy.check.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    let predicate = match parse::parse(expression, &probe) {
                        Ok(predicate) => predicate,
                        Err(reason) => {
                            problems.push(PolicyError::Malformed {
                                policy: policy.name.clone(),
                                table: policy.table.clone(),
                                reason,
                            });
                            continue;
                        }
                    };
                    let mut referenced = Vec::new();
                    parse::referenced_columns(&predicate, &mut referenced);
                    let Some(known) = columns.get(&policy.table) else {
                        continue;
                    };
                    for column in referenced {
                        if !known.contains(&column) {
                            problems.push(PolicyError::UnknownColumn {
                                policy: policy.name.clone(),
                                table: policy.table.clone(),
                                column,
                            });
                        }
                    }
                }
            }
        }
        problems
    }
}
