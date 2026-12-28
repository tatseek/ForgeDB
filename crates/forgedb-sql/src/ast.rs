//! The typed query representation.
//!
//! Request parameters are parsed into these types before any SQL is produced.
//! Keeping the two steps apart is what lets the grammar be tested without a
//! database and the generator be tested without a request.

use forgedb_db::Value;

/// Which columns a response should carry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selection {
    /// Every column of the table.
    #[default]
    All,
    /// A specific, schema-validated list, in the order requested.
    Columns(Vec<String>),
}

/// A comparison applied to one column.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    /// The column, already validated against the schema.
    pub column: String,
    /// The comparison to apply.
    pub operator: Operator,
}

/// The comparisons ForgeDB supports.
///
/// Flat only: there is no nesting and no `or`. Boolean composition is deferred
/// until this grammar is proven, per the project specification.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Operator {
    /// `eq.` — equal.
    Eq(Value),
    /// `neq.` — not equal.
    Neq(Value),
    /// `gt.` — greater than.
    Gt(Value),
    /// `gte.` — greater than or equal.
    Gte(Value),
    /// `lt.` — less than.
    Lt(Value),
    /// `lte.` — less than or equal.
    Lte(Value),
    /// `like.` — pattern match, `*` standing for `%`.
    Like(String),
    /// `ilike.` — case-insensitive pattern match.
    ILike(String),
    /// `in.(a,b,c)` — membership. Never empty.
    In(Vec<Value>),
    /// `is.null` / `is.not.null` / `is.true` / `is.false`.
    Is(IsOperand),
}

/// The keywords accepted by `is.`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsOperand {
    /// `is.null`
    Null,
    /// `is.not.null`
    NotNull,
    /// `is.true`
    True,
    /// `is.false`
    False,
}

impl Operator {
    /// Evaluates the comparison against a value already in hand.
    ///
    /// Used for `WITH CHECK`, where the row exists and no SQL is involved.
    /// SQL's three-valued logic is preserved: a comparison with NULL is not
    /// true, so a NULL column never satisfies an equality check.
    pub fn matches(&self, value: &Value) -> bool {
        use std::cmp::Ordering;

        let compare = |operand: &Value| -> Option<Ordering> {
            if value.is_null() || operand.is_null() {
                return None;
            }
            match (value, operand) {
                (Value::Integer(a), Value::Integer(b)) => a.partial_cmp(b),
                (Value::Real(a), Value::Real(b)) => a.partial_cmp(b),
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "mixed-type comparison, as SQLite does"
                )]
                (Value::Integer(a), Value::Real(b)) => (*a as f64).partial_cmp(b),
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "mixed-type comparison, as SQLite does"
                )]
                (Value::Real(a), Value::Integer(b)) => a.partial_cmp(&(*b as f64)),
                (Value::Text(a), Value::Text(b)) => a.partial_cmp(b),
                (Value::Blob(a), Value::Blob(b)) => a.partial_cmp(b),
                // Different storage classes never compare equal.
                _ => None,
            }
        };

        match self {
            Operator::Eq(operand) => compare(operand) == Some(Ordering::Equal),
            Operator::Neq(operand) => {
                matches!(compare(operand), Some(Ordering::Less | Ordering::Greater))
            }
            Operator::Gt(operand) => compare(operand) == Some(Ordering::Greater),
            Operator::Gte(operand) => {
                matches!(compare(operand), Some(Ordering::Greater | Ordering::Equal))
            }
            Operator::Lt(operand) => compare(operand) == Some(Ordering::Less),
            Operator::Lte(operand) => {
                matches!(compare(operand), Some(Ordering::Less | Ordering::Equal))
            }
            Operator::In(operands) => operands
                .iter()
                .any(|operand| compare(operand) == Some(Ordering::Equal)),
            Operator::Is(operand) => match operand {
                IsOperand::Null => value.is_null(),
                IsOperand::NotNull => !value.is_null(),
                IsOperand::True => value.as_integer().is_some_and(|n| n != 0),
                IsOperand::False => value.as_integer().is_some_and(|n| n == 0),
            },
            // Pattern matching is not evaluated in memory; a policy that uses it
            // cannot be checked without the engine, so it fails closed.
            Operator::Like(_) | Operator::ILike(_) => false,
        }
    }
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Ascending.
    Asc,
    /// Descending.
    Desc,
}

/// Where NULLs sort relative to values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nulls {
    /// NULLs first.
    First,
    /// NULLs last.
    Last,
}

/// One term of an `order=` clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ordering {
    /// The column, already validated against the schema.
    pub column: String,
    /// Sort direction.
    pub direction: Direction,
    /// Explicit NULL placement, when the caller asked for one.
    pub nulls: Option<Nulls>,
}

/// What a mutation should return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Returning {
    /// No body. The default, matching PostgREST.
    #[default]
    Minimal,
    /// The affected rows.
    Representation,
}

/// A parsed, schema-validated query.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    /// Columns to return.
    pub selection: Selection,
    /// Filters, combined with AND.
    pub filters: Vec<Filter>,
    /// Ordering terms, applied in order.
    pub order: Vec<Ordering>,
    /// Maximum rows to return.
    pub limit: Option<usize>,
    /// Rows to skip.
    pub offset: Option<usize>,
}

impl Query {
    /// Whether any filter was supplied.
    ///
    /// Mutations consult this: an unfiltered `PATCH` or `DELETE` is refused
    /// rather than applied to every row.
    pub fn is_filtered(&self) -> bool {
        !self.filters.is_empty()
    }
}
