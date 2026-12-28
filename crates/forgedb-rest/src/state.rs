//! Shared state handed to every handler.

use forgedb_db::Database;

use crate::health::HealthState;

/// State available to all routes.
///
/// Cloning is cheap: the database handle is reference-counted.
#[derive(Debug, Clone)]
pub struct AppState {
    db: Database,
    health: HealthState,
}

impl AppState {
    /// Builds application state around an open database.
    pub fn new(db: Database) -> Self {
        Self {
            db,
            health: HealthState::new(),
        }
    }

    /// The database handle.
    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Process-level health facts.
    pub fn health(&self) -> &HealthState {
        &self.health
    }
}
