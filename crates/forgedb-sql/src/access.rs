//! The access decision that every generated statement must carry.
//!
//! Row-level security is not a filter that callers remember to add. Every
//! `build_*` function takes an [`Access`] value, so a new route cannot reach the
//! database without first deciding what the caller is allowed to touch. The
//! decision is made in `forgedb-rls`; this type is the shape it must take.
//!
//! There is no `Default`, and no constructor that produces [`Access::Unrestricted`]
//! implicitly. Unrestricted access has to be written out, which makes it
//! greppable in review.

use forgedb_db::Value;

use crate::ast::Filter;

/// What a caller may do with the rows of one table.
#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    /// No restriction. Service-role callers, and tables without RLS enabled.
    Unrestricted,
    /// Rows must satisfy this predicate.
    Restricted(Predicate),
    /// Nothing is permitted. The statement is never built.
    Denied,
}

/// A boolean condition over a row.
///
/// Parallel to the caller-facing [`crate::ast::Condition`], and deliberately a
/// separate type. A policy carries [`Predicate::Always`] and
/// [`Predicate::Never`] so that one which cannot match any row is refused
/// before SQL is produced, and it has no negation, because a policy is written
/// by an operator rather than parsed from a request. Keeping the two apart is
/// what lets the generator bracket one against the other; see ADR-0029.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    /// Always true.
    Always,
    /// Always false.
    Never,
    /// A single column comparison.
    Filter(Filter),
    /// Every member must hold.
    All(Vec<Predicate>),
    /// At least one member must hold.
    Any(Vec<Predicate>),
}

impl Predicate {
    /// Folds obviously constant predicates away.
    ///
    /// Done before generation so that a policy which cannot match — for example
    /// one comparing a column to `auth.uid()` for an anonymous caller — becomes
    /// [`Predicate::Never`], and the statement is refused rather than run.
    pub fn simplify(self) -> Self {
        match self {
            Predicate::All(parts) => {
                let mut kept = Vec::with_capacity(parts.len());
                for part in parts {
                    match part.simplify() {
                        Predicate::Never => return Predicate::Never,
                        Predicate::Always => {}
                        other => kept.push(other),
                    }
                }
                match kept.len() {
                    0 => Predicate::Always,
                    1 => kept.remove(0),
                    _ => Predicate::All(kept),
                }
            }
            Predicate::Any(parts) => {
                let mut kept = Vec::with_capacity(parts.len());
                for part in parts {
                    match part.simplify() {
                        Predicate::Always => return Predicate::Always,
                        Predicate::Never => {}
                        other => kept.push(other),
                    }
                }
                match kept.len() {
                    0 => Predicate::Never,
                    1 => kept.remove(0),
                    _ => Predicate::Any(kept),
                }
            }
            other => other,
        }
    }

    /// Evaluates the predicate against a row already in hand.
    ///
    /// Used for `WITH CHECK`: an inserted or updated row is tested after the
    /// database has applied defaults, so a policy on a defaulted column is
    /// still enforced.
    ///
    /// A column the row does not carry evaluates to `false`, not `true`: an
    /// unanswerable check fails closed.
    pub fn matches(&self, row: &dyn RowView) -> bool {
        match self {
            Predicate::Always => true,
            Predicate::Never => false,
            Predicate::All(parts) => parts.iter().all(|part| part.matches(row)),
            Predicate::Any(parts) => parts.iter().any(|part| part.matches(row)),
            Predicate::Filter(filter) => match row.column(&filter.column) {
                Some(value) => filter.operator.matches(value),
                None => false,
            },
        }
    }
}

/// Read access to one row's columns, for `WITH CHECK` evaluation.
pub trait RowView {
    /// The value of a column, if the row carries it.
    fn column(&self, name: &str) -> Option<&Value>;
}

impl RowView for forgedb_db::Row<'_> {
    fn column(&self, name: &str) -> Option<&Value> {
        // The inherent method, which returns an error for an absent column.
        // A missing column becomes `None`, and [`Predicate::matches`] treats
        // that as a failed check.
        forgedb_db::Row::column(self, name).ok()
    }
}
