//! An engine-neutral description of a database.
//!
//! Neither SQLite nor PostgreSQL appears in these types. Introspection fills
//! the model from SQLite; DDL generation reads it to produce PostgreSQL. A
//! third engine would add one reader and one writer, not a rewrite.
//!
//! Anything the model cannot represent is recorded as an [`Unsupported`] entry
//! rather than dropped. A migration that silently omits a trigger is worse than
//! one that refuses to run.

use crate::pgtype::{PostgresType, Widening};

/// A whole database, as the migration understands it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaModel {
    /// Every user table, in name order.
    pub tables: Vec<Table>,
    /// Objects the migration cannot carry across.
    pub unsupported: Vec<Unsupported>,
    /// Mappings that succeeded but changed something worth stating.
    pub notes: Vec<Note>,
    /// ForgeDB's own tables, which are state rather than the operator's data.
    pub excluded: Vec<String>,
}

impl SchemaModel {
    /// Looks up a table by exact name.
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// Whether anything would be left behind by migrating this model.
    pub fn is_complete(&self) -> bool {
        self.unsupported.is_empty()
    }
}

/// One table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The table's name, as stored.
    pub name: String,
    /// Columns, in declaration order.
    pub columns: Vec<Column>,
    /// Primary-key columns, in key order. Empty when there is no primary key.
    pub primary_key: Vec<String>,
    /// The column that is SQLite's `INTEGER PRIMARY KEY`, if any.
    ///
    /// Such a column is an alias for the rowid: it assigns itself when the
    /// insert omits it. PostgreSQL's equivalent is an identity column, and
    /// losing that would turn every later insert into a not-null violation.
    pub rowid_alias: Option<String>,
    /// Foreign keys declared on this table.
    pub foreign_keys: Vec<ForeignKey>,
    /// Indexes, including those implied by `UNIQUE` constraints.
    pub indexes: Vec<Index>,
}

impl Table {
    /// Looks up a column by exact name.
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// The columns to order by when comparing this table across engines.
    ///
    /// The primary key when there is one, every column otherwise. Both engines
    /// are asked for the same order, which is what makes a row-by-row
    /// comparison possible at all.
    pub fn ordering(&self) -> Vec<String> {
        if self.primary_key.is_empty() {
            self.columns
                .iter()
                .map(|column| column.name.clone())
                .collect()
        } else {
            self.primary_key.clone()
        }
    }
}

/// One column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// The column's name, as stored.
    pub name: String,
    /// The declared type, verbatim, as SQLite recorded it.
    pub declared_type: String,
    /// The PostgreSQL type it becomes.
    pub target: PostgresType,
    /// Whether the column accepts NULL.
    pub nullable: bool,
    /// The column's default, already translated for the target.
    ///
    /// The one place the model is not engine-neutral, and deliberately so: a
    /// default is a SQL fragment, and the translation has to be decided where
    /// the source's spelling is still in hand. A default that cannot be
    /// translated becomes an [`Unsupported`] entry and never arrives here, so
    /// this is never a guess.
    pub default: Option<String>,
}

/// A foreign key.
///
/// Applied *after* the data transfer, as an `ALTER TABLE`. That removes any
/// need to order the transfer, and makes PostgreSQL's acceptance of the
/// constraint the proof that referential integrity survived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignKey {
    /// Columns on this table.
    pub columns: Vec<String>,
    /// The table referenced.
    pub parent_table: String,
    /// Columns on the referenced table, in the same order.
    pub parent_columns: Vec<String>,
    /// What happens to this row when the parent is deleted.
    pub on_delete: Action,
    /// What happens to this row when the parent key changes.
    pub on_update: Action,
}

/// A referential action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Action {
    /// The default in both engines.
    #[default]
    NoAction,
    /// Refuse while children exist.
    Restrict,
    /// Null the referencing columns.
    SetNull,
    /// Reset the referencing columns to their defaults.
    SetDefault,
    /// Delete or update the children too.
    Cascade,
}

impl Action {
    /// Reads SQLite's spelling.
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_uppercase().as_str() {
            "RESTRICT" => Action::Restrict,
            "SET NULL" => Action::SetNull,
            "SET DEFAULT" => Action::SetDefault,
            "CASCADE" => Action::Cascade,
            // "NO ACTION", and anything unrecognised. Both engines treat an
            // unknown action as the default, so this cannot change behaviour.
            _ => Action::NoAction,
        }
    }

    /// The SQL clause, or `None` when it is the default and can be omitted.
    pub fn as_sql(self) -> Option<&'static str> {
        match self {
            Action::NoAction => None,
            Action::Restrict => Some("RESTRICT"),
            Action::SetNull => Some("SET NULL"),
            Action::SetDefault => Some("SET DEFAULT"),
            Action::Cascade => Some("CASCADE"),
        }
    }
}

/// An index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// The index's name, as stored.
    pub name: String,
    /// Indexed columns, in order.
    pub columns: Vec<String>,
    /// Whether it enforces uniqueness.
    pub unique: bool,
    /// Whether it came from a `UNIQUE` constraint rather than `CREATE INDEX`.
    ///
    /// Constraint-backed indexes are emitted as table constraints, so that the
    /// target schema reads the way the source did.
    pub from_constraint: bool,
}

/// Why an object cannot be migrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedKind {
    /// A column whose declared type has no mapping.
    ColumnType,
    /// A view.
    View,
    /// A trigger.
    Trigger,
    /// A virtual table (FTS, R-Tree, and the rest).
    VirtualTable,
    /// A generated or computed column.
    GeneratedColumn,
    /// A `CHECK` constraint, whose expression is arbitrary SQL.
    CheckConstraint,
    /// A non-default collation on a column or index.
    Collation,
    /// An index over an expression rather than plain columns.
    ExpressionIndex,
    /// A partial index (`CREATE INDEX ... WHERE ...`).
    PartialIndex,
    /// A default that is an expression neither engine spells the same way.
    DefaultExpression,
}

impl UnsupportedKind {
    /// A short noun for the report.
    pub fn describe(self) -> &'static str {
        match self {
            Self::ColumnType => "column type",
            Self::View => "view",
            Self::Trigger => "trigger",
            Self::VirtualTable => "virtual table",
            Self::GeneratedColumn => "generated column",
            Self::CheckConstraint => "check constraint",
            Self::Collation => "collation",
            Self::ExpressionIndex => "expression index",
            Self::PartialIndex => "partial index",
            Self::DefaultExpression => "default expression",
        }
    }
}

/// An object the migration will not carry across.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// What kind of object it is.
    pub kind: UnsupportedKind,
    /// Where it is, e.g. `people.score` or `people`.
    pub object: String,
    /// What the migration would have had to guess.
    pub detail: String,
}

/// A mapping that succeeded but changed something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// Where it applies, e.g. `people.name`.
    pub object: String,
    /// What changed, and why.
    pub detail: String,
}

impl Note {
    /// Builds a note from a type widening.
    pub fn widening(object: impl Into<String>, widening: Widening) -> Self {
        Self {
            object: object.into(),
            detail: widening.describe().to_owned(),
        }
    }
}
