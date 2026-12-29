//! What the migration did, and what it refused to do.
//!
//! The report is the deliverable, not a side effect. A migration that moved
//! nine tables and quietly skipped a tenth is indistinguishable from a complete
//! one unless something says so, so every omission is listed, every mapping
//! that changed a type is listed, and the verification result is per table.

use serde::Serialize;

use crate::model::{Note, Unsupported};
use crate::verify::TableVerification;

/// The outcome for one table.
#[derive(Debug, Clone, Serialize)]
pub struct TableOutcome {
    /// The table's name.
    pub table: String,
    /// Rows written to the target.
    pub rows_copied: u64,
    /// The comparison of the two sides, when verification ran.
    pub verification: Option<VerificationSummary>,
}

/// A table's verification, flattened for the report.
#[derive(Debug, Clone, Serialize)]
pub struct VerificationSummary {
    /// Whether every check agreed.
    pub passed: bool,
    /// Rows counted on the source.
    pub source_rows: u64,
    /// Rows counted on the target.
    pub target_rows: u64,
    /// Digest of the source's rows.
    pub source_digest: String,
    /// Digest of the target's rows.
    pub target_digest: String,
    /// Whether the digest covers row order as well as contents.
    pub ordered: bool,
    /// Whether the primary key holds no duplicates. `None` without one.
    pub primary_key_unique: Option<bool>,
    /// The first disagreement, when there is one.
    pub failure: Option<String>,
}

impl From<&TableVerification> for VerificationSummary {
    fn from(verification: &TableVerification) -> Self {
        Self {
            passed: verification.passed(),
            source_rows: verification.source_rows,
            target_rows: verification.target_rows,
            source_digest: verification.source_digest.clone(),
            target_digest: verification.target_digest.clone(),
            ordered: verification.ordered,
            primary_key_unique: verification.primary_key_unique,
            failure: verification.failure(),
        }
    }
}

/// An object the migration left behind, rendered for the report.
#[derive(Debug, Clone, Serialize)]
pub struct UnsupportedEntry {
    /// What kind of object it is.
    pub kind: String,
    /// Where it is.
    pub object: String,
    /// What the migration would have had to guess.
    pub detail: String,
}

impl From<&Unsupported> for UnsupportedEntry {
    fn from(entry: &Unsupported) -> Self {
        Self {
            kind: entry.kind.describe().to_owned(),
            object: entry.object.clone(),
            detail: entry.detail.clone(),
        }
    }
}

/// A mapping that changed something, rendered for the report.
#[derive(Debug, Clone, Serialize)]
pub struct NoteEntry {
    /// Where it applies.
    pub object: String,
    /// What changed, and why.
    pub detail: String,
}

impl From<&Note> for NoteEntry {
    fn from(note: &Note) -> Self {
        Self {
            object: note.object.clone(),
            detail: note.detail.clone(),
        }
    }
}

/// Everything the migration did.
///
/// Carries no connection string. The target is identified by its server
/// version, which is what an operator actually needs to read later.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Whether anything was written to the target.
    pub applied: bool,
    /// The target server's version, when one was contacted.
    pub target_version: Option<String>,
    /// Whether the connection carrying the rows was encrypted, in words.
    ///
    /// A migration moves every row of a database. A report that does not say
    /// how they crossed the network leaves the most important property of the
    /// transfer to be assumed.
    pub transport: String,
    /// Per-table outcomes, in name order.
    pub tables: Vec<TableOutcome>,
    /// Objects that were not carried across.
    pub unsupported: Vec<UnsupportedEntry>,
    /// Mappings that succeeded but changed something.
    pub notes: Vec<NoteEntry>,
    /// ForgeDB's own tables, which are never migrated.
    pub excluded: Vec<String>,
    /// Foreign-key constraints added, and so validated, on the target.
    pub foreign_keys_added: usize,
    /// Indexes created on the target.
    pub indexes_created: usize,
    /// The DDL that was, or would have been, applied.
    pub schema_sql: String,
}

impl Report {
    /// Whether the migration landed with every check passing.
    pub fn succeeded(&self) -> bool {
        self.applied
            && self.unsupported.is_empty()
            && self
                .tables
                .iter()
                .all(|table| table.verification.as_ref().is_none_or(|check| check.passed))
    }

    /// Total rows written.
    pub fn rows_copied(&self) -> u64 {
        self.tables.iter().map(|table| table.rows_copied).sum()
    }

    /// The report as text, for a terminal.
    pub fn render(&self) -> String {
        let mut out = String::new();

        out.push_str("ForgeDB → PostgreSQL migration report\n");
        out.push_str("=====================================\n\n");

        match &self.target_version {
            Some(version) => out.push_str(&format!("Target: {version}\n")),
            None => out.push_str("Target: not contacted (dry run)\n"),
        }
        out.push_str(&format!("Transport: {}\n", self.transport));
        out.push_str(&format!(
            "Status: {}\n\n",
            if !self.applied {
                "nothing applied"
            } else if self.succeeded() {
                "applied and verified"
            } else {
                "applied with problems — read on"
            }
        ));

        if self.tables.is_empty() {
            out.push_str("No tables to migrate.\n\n");
        } else {
            out.push_str("Tables\n------\n");
            for table in &self.tables {
                let verdict = match &table.verification {
                    None => "not verified".to_owned(),
                    Some(check) if check.passed => format!(
                        "verified, {} digest {}",
                        if check.ordered {
                            "ordered"
                        } else {
                            "order-independent"
                        },
                        &check.source_digest[..check.source_digest.len().min(16)],
                    ),
                    Some(check) => format!(
                        "FAILED — {}",
                        check.failure.as_deref().unwrap_or("see the JSON report")
                    ),
                };
                out.push_str(&format!(
                    "  {:<28} {:>10} row(s) {}  {verdict}\n",
                    table.table,
                    table.rows_copied,
                    if self.applied { "copied" } else { "to copy" },
                ));
            }
            // A dry run's numbers describe work that has not happened. Saying
            // so here is the difference between a plan and a receipt.
            out.push_str(&format!(
                "\n  {} row(s) across {} table(s); {} foreign key(s) {}, \
                 {} index(es) {}\n\n",
                self.rows_copied(),
                self.tables.len(),
                self.foreign_keys_added,
                if self.applied {
                    "validated"
                } else {
                    "to validate"
                },
                self.indexes_created,
                if self.applied { "created" } else { "to create" },
            ));
        }

        if self.unsupported.is_empty() {
            out.push_str("Unsupported objects\n-------------------\n  None.\n\n");
        } else {
            out.push_str(&format!(
                "Unsupported objects ({})\n-------------------{}\n",
                self.unsupported.len(),
                "-".repeat(self.unsupported.len().to_string().len() + 2),
            ));
            out.push_str("  These were NOT migrated. Recreate them on the target by hand.\n\n");
            for entry in &self.unsupported {
                out.push_str(&format!("  {} `{}`\n", entry.kind, entry.object));
                out.push_str(&format!("      {}\n", entry.detail));
            }
            out.push('\n');
        }

        if !self.notes.is_empty() {
            out.push_str("Notes\n-----\n");
            for note in &self.notes {
                out.push_str(&format!("  {}\n      {}\n", note.object, note.detail));
            }
            out.push('\n');
        }

        if !self.excluded.is_empty() {
            out.push_str("Not included\n------------\n");
            out.push_str(
                "  ForgeDB's own tables hold accounts, sessions and policies. They are the\n  \
                 server's state, not your data, and their shape means nothing to whatever\n  \
                 you run on PostgreSQL:\n",
            );
            for name in &self.excluded {
                out.push_str(&format!("      {name}\n"));
            }
            out.push('\n');
        }

        out
    }
}
