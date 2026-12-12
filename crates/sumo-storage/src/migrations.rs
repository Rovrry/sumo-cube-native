//! Versioned SQLite schema migrations driven by `PRAGMA user_version`.

use rusqlite::Connection;

use crate::repo::StorageError;

/// Initial schema DDL covering all 9 domain tables, indexes, and `states_fts`.
const SCHEMA_V1_SQL: &str = include_str!("schema.sql");

/// Latest schema version applied by [`migrate`].
pub const CURRENT_SCHEMA_VERSION: i64 = 1;

/// Applies any pending schema migrations inside an atomic SQLite transaction.
pub fn migrate(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < CURRENT_SCHEMA_VERSION {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V1_SQL)?;
        tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
        tx.commit()?;
    }
    Ok(())
}
