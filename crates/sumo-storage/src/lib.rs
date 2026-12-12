//! SQLite persistence (WAL + FTS5) and JSON backup codec for SuMo.

pub mod backup_codec;
pub mod migrations;
pub mod repo;
pub mod seed;

pub use backup_codec::ImportReport;
pub use repo::{escape_fts5_query, ModuleProgress, PragmaStatus, SearchHit, Storage, StorageError};
pub use seed::SeedReport;

/// Returns the crate version identifier.
pub fn storage_version() -> &'static str {
    sumo_core::core_version()
}
