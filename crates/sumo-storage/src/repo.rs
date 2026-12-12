//! SQLite repository CRUD, mastery rollup, FTS5 search, and connection PRAGMA setup.

use std::collections::HashSet;
use std::path::Path;
use std::str::FromStr;

use chrono::{SecondsFormat, Utc};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use thiserror::Error;

use sumo_core::cube::moves::format_formula;
use sumo_core::domain::{
    BackupRecord, CubeMode, EntityType, FormulaRecord, ImageType, LetterImageRecord, ModuleRecord,
    SetRecord, SolvePenalty, SolveRecord, SolveSource, StateRecord,
};
use sumo_core::legend::svg_sanitizer::{sanitize_image_payload, sanitize_svg};

use crate::migrations;

/// Storage-layer failure modes.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("domain value parse error: {0}")]
    DomainParse(#[from] sumo_core::DomainParseError),
    #[error("invalid storage input: {0}")]
    InvalidInput(String),
    #[error("{entity} not found: {id}")]
    NotFound { entity: &'static str, id: String },
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("operation forbidden: {0}")]
    Forbidden(String),
}

/// Active SQLite connection PRAGMA configuration returned by [`Storage::pragma_status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PragmaStatus {
    pub journal_mode: String,
    pub foreign_keys: i64,
    pub synchronous: i64,
    pub cache_size: i64,
}

/// Aggregated mastery progress for a single module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleProgress {
    pub mastered: usize,
    pub total: usize,
    pub percent: u8,
}

/// Full-text search hit returned by [`Storage::search_states_fts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub state_id: i64,
    pub cube_mode: CubeMode,
    pub code: String,
    pub name: String,
    pub desc: String,
    pub formulas_text: String,
    pub mastered: bool,
}

/// Main persistence gateway backed by SQLite (WAL + FTS5).
pub struct Storage {
    conn: Connection,
}

impl Storage {
    /// Opens (or creates) a file-backed SQLite database, applies PRAGMAs, and runs migrations.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path)?;
        Self::init_connection(&mut conn)?;
        Ok(Self { conn })
    }

    /// Opens an in-memory SQLite database, applies PRAGMAs, and runs migrations.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory()?;
        Self::init_connection(&mut conn)?;
        Ok(Self { conn })
    }

    fn init_connection(conn: &mut Connection) -> Result<(), StorageError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -2000;",
        )?;
        migrations::migrate(conn)?;
        Ok(())
    }

    /// Reads back the live PRAGMA values on this connection.
    pub fn pragma_status(&self) -> Result<PragmaStatus, StorageError> {
        let journal_mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let foreign_keys: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        let synchronous: i64 = self
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        let cache_size: i64 = self
            .conn
            .query_row("PRAGMA cache_size", [], |row| row.get(0))?;
        Ok(PragmaStatus {
            journal_mode,
            foreign_keys,
            synchronous,
            cache_size,
        })
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub(crate) fn now_iso() -> String {
        Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// Synchronizes a single state's FTS5 row inside an active transaction.
    pub(crate) fn sync_state_fts_tx(
        tx: &Transaction<'_>,
        state_id: i64,
    ) -> Result<(), StorageError> {
        tx.execute("DELETE FROM states_fts WHERE state_id = ?1", [state_id])?;

        let state_row = tx
            .query_row(
                "SELECT code, name, desc, cube_mode FROM states WHERE id = ?1",
                [state_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;

        let Some((code, name, desc, cube_mode)) = state_row else {
            return Ok(());
        };

        let mut stmt = tx.prepare(
            "SELECT content, formatted, remark FROM formulas WHERE state_id = ?1 ORDER BY sort ASC, id ASC",
        )?;
        let rows = stmt.query_map([state_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        let mut formula_parts = Vec::new();
        for row in rows {
            let (content, formatted, remark) = row?;
            let f_trim = formatted.trim();
            let c_trim = content.trim();
            if !f_trim.is_empty() {
                formula_parts.push(f_trim.to_string());
            }
            if !c_trim.is_empty() && c_trim != f_trim {
                formula_parts.push(c_trim.to_string());
            }
            let r_trim = remark.trim();
            if !r_trim.is_empty() {
                formula_parts.push(r_trim.to_string());
            }
        }
        drop(stmt);

        let formulas_text = formula_parts.join(" ");
        tx.execute(
            "INSERT INTO states_fts (state_id, cube_mode, code, name, desc, formulas_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![state_id, cube_mode, code, name, desc, formulas_text],
        )?;
        Ok(())
    }

    /// Rebuilds the entire `states_fts` index from `states` and `formulas` inside a transaction.
    pub(crate) fn rebuild_all_fts_tx(tx: &Transaction<'_>) -> Result<(), StorageError> {
        tx.execute("DELETE FROM states_fts", [])?;
        let mut stmt = tx.prepare("SELECT id FROM states ORDER BY id ASC")?;
        let state_ids = stmt
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        for state_id in state_ids {
            Self::sync_state_fts_tx(tx, state_id)?;
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Modules
    // -------------------------------------------------------------------------

    /// Lists all modules belonging to `mode`, ordered by `sort ASC, id ASC`.
    pub fn list_modules(&self, mode: CubeMode) -> Result<Vec<ModuleRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, desc, type, sort, cube_mode, color, folder, icon_svg, create_time
             FROM modules
             WHERE cube_mode = ?1
             ORDER BY sort ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([mode.as_str()], row_to_module)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Inserts a new module and returns its generated ID.
    pub fn add_module(&mut self, module: &ModuleRecord) -> Result<i64, StorageError> {
        let name = module.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "module name cannot be empty".into(),
            ));
        }
        let duplicate: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM modules WHERE cube_mode = ?1 AND name = ?2)",
            params![module.cube_mode.as_str(), name],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(StorageError::Conflict(format!(
                "module \"{name}\" already exists under mode {}",
                module.cube_mode
            )));
        }

        let clean_icon = sanitize_optional_svg(module.icon_svg.as_deref());
        let color = normalize_color(&module.color);
        let create_time = resolve_timestamp(&module.create_time);
        let folder = module
            .folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        self.conn.execute(
            "INSERT INTO modules (name, desc, type, sort, cube_mode, color, folder, icon_svg, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                name,
                module.desc.trim(),
                module.entity_type.as_str(),
                module.sort,
                module.cube_mode.as_str(),
                color,
                folder,
                clean_icon,
                create_time,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Updates an existing module record.
    pub fn update_module(&mut self, module: &ModuleRecord) -> Result<(), StorageError> {
        let Some(id) = module.id else {
            return Err(StorageError::InvalidInput(
                "module.id is required for update".into(),
            ));
        };
        let name = module.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "module name cannot be empty".into(),
            ));
        }

        let tx = self.conn.transaction()?;
        let old_mode = query_entity_mode_tx(&tx, ModeEntity::Module, id)?;
        if module.cube_mode != old_mode {
            let has_sets: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sets WHERE module_id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            if has_sets {
                return Err(StorageError::InvalidInput(format!(
                    "cannot change module {id} cube_mode from {old_mode} to {} while child sets exist",
                    module.cube_mode
                )));
            }
        }

        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM modules WHERE cube_mode = ?1 AND name = ?2 AND id != ?3)",
            params![module.cube_mode.as_str(), name, id],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(StorageError::Conflict(format!(
                "module \"{name}\" already exists under mode {}",
                module.cube_mode
            )));
        }

        let clean_icon = sanitize_optional_svg(module.icon_svg.as_deref());
        let color = normalize_color(&module.color);
        let folder = module
            .folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let affected = tx.execute(
            "UPDATE modules
             SET name = ?1, desc = ?2, type = ?3, sort = ?4, cube_mode = ?5,
                 color = ?6, folder = ?7, icon_svg = ?8
             WHERE id = ?9",
            params![
                name,
                module.desc.trim(),
                module.entity_type.as_str(),
                module.sort,
                module.cube_mode.as_str(),
                color,
                folder,
                clean_icon,
                id,
            ],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "module",
                id: id.to_string(),
            });
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a custom module along with its sets and unshared states/formulas/FTS entries.
    pub fn delete_module(&mut self, module_id: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let entity_type: Option<String> = tx
            .query_row(
                "SELECT type FROM modules WHERE id = ?1",
                [module_id],
                |row| row.get(0),
            )
            .optional()?;

        let Some(raw_type) = entity_type else {
            return Err(StorageError::NotFound {
                entity: "module",
                id: module_id.to_string(),
            });
        };
        if raw_type.parse::<EntityType>()? == EntityType::BuiltIn {
            return Err(StorageError::Forbidden(
                "cannot delete built-in module".into(),
            ));
        }

        let mut stmt = tx.prepare(
            "SELECT DISTINCT r.state_id
             FROM state_set_rel r
             INNER JOIN sets s ON s.id = r.set_id
             WHERE s.module_id = ?1",
        )?;
        let candidate_states = stmt
            .query_map([module_id], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        tx.execute("DELETE FROM modules WHERE id = ?1", [module_id])?;

        for state_id in candidate_states {
            let still_linked: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM state_set_rel WHERE state_id = ?1)",
                [state_id],
                |row| row.get(0),
            )?;
            if !still_linked {
                tx.execute("DELETE FROM states WHERE id = ?1", [state_id])?;
                tx.execute("DELETE FROM states_fts WHERE state_id = ?1", [state_id])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Sets
    // -------------------------------------------------------------------------

    /// Lists sets belonging to `module_id`, ordered by `sort ASC, id ASC`.
    pub fn list_sets(&self, module_id: i64) -> Result<Vec<SetRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, module_id, name, desc, type, sort, cube_mode, create_time
             FROM sets
             WHERE module_id = ?1
             ORDER BY sort ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([module_id], row_to_set)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Lists all sets currently linked to `state_id`.
    pub fn list_sets_for_state(&self, state_id: i64) -> Result<Vec<SetRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.module_id, s.name, s.desc, s.type, s.sort, s.cube_mode, s.create_time
             FROM sets s
             INNER JOIN state_set_rel r ON r.set_id = s.id
             WHERE r.state_id = ?1
             ORDER BY s.sort ASC, s.id ASC",
        )?;
        let rows = stmt
            .query_map([state_id], row_to_set)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Inserts a new set under a module and returns its generated ID.
    pub fn add_set(&mut self, set: &SetRecord) -> Result<i64, StorageError> {
        let name = set.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "set name cannot be empty".into(),
            ));
        }

        let tx = self.conn.transaction()?;
        let parent_mode = query_entity_mode_tx(&tx, ModeEntity::Module, set.module_id)?;
        if set.cube_mode != parent_mode {
            return Err(StorageError::InvalidInput(format!(
                "set cube_mode ({}) does not match parent module {} cube_mode ({parent_mode})",
                set.cube_mode, set.module_id
            )));
        }

        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sets WHERE module_id = ?1 AND name = ?2)",
            params![set.module_id, name],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(StorageError::Conflict(format!(
                "set \"{name}\" already exists under module {}",
                set.module_id
            )));
        }

        let create_time = resolve_timestamp(&set.create_time);
        tx.execute(
            "INSERT INTO sets (module_id, name, desc, type, sort, cube_mode, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                set.module_id,
                name,
                set.desc.trim(),
                set.entity_type.as_str(),
                set.sort,
                set.cube_mode.as_str(),
                create_time,
            ],
        )?;
        let set_id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(set_id)
    }

    /// Updates an existing set's metadata.
    pub fn update_set(&mut self, set: &SetRecord) -> Result<(), StorageError> {
        let Some(id) = set.id else {
            return Err(StorageError::InvalidInput(
                "set.id is required for update".into(),
            ));
        };
        let name = set.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "set name cannot be empty".into(),
            ));
        }

        let tx = self.conn.transaction()?;
        let old_mode = query_entity_mode_tx(&tx, ModeEntity::Set, id)?;
        let parent_mode = query_entity_mode_tx(&tx, ModeEntity::Module, set.module_id)?;
        if set.cube_mode != parent_mode {
            return Err(StorageError::InvalidInput(format!(
                "set cube_mode ({}) does not match parent module {} cube_mode ({parent_mode})",
                set.cube_mode, set.module_id
            )));
        }
        if set.cube_mode != old_mode {
            let has_rels: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM state_set_rel WHERE set_id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            if has_rels {
                return Err(StorageError::InvalidInput(format!(
                    "cannot change set {id} cube_mode from {old_mode} to {} while child state relations exist",
                    set.cube_mode
                )));
            }
        }

        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sets WHERE module_id = ?1 AND name = ?2 AND id != ?3)",
            params![set.module_id, name, id],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(StorageError::Conflict(format!(
                "set \"{name}\" already exists under module {}",
                set.module_id
            )));
        }

        let affected = tx.execute(
            "UPDATE sets
             SET module_id = ?1, name = ?2, desc = ?3, type = ?4, sort = ?5, cube_mode = ?6
             WHERE id = ?7",
            params![
                set.module_id,
                name,
                set.desc.trim(),
                set.entity_type.as_str(),
                set.sort,
                set.cube_mode.as_str(),
                id,
            ],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "set",
                id: id.to_string(),
            });
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a custom set (`type = 'custom'`), keeping shared `states` and `formulas` intact.
    /// Refuses deleting `type = 'builtIn'` sets.
    pub fn delete_set(&mut self, set_id: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let entity_type: Option<String> = tx
            .query_row("SELECT type FROM sets WHERE id = ?1", [set_id], |row| {
                row.get(0)
            })
            .optional()?;

        let Some(raw_type) = entity_type else {
            return Err(StorageError::NotFound {
                entity: "set",
                id: set_id.to_string(),
            });
        };
        if raw_type.parse::<EntityType>()? == EntityType::BuiltIn {
            return Err(StorageError::Forbidden("cannot delete built-in set".into()));
        }

        tx.execute("DELETE FROM sets WHERE id = ?1", [set_id])?;
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // States & Cross-set Relations
    // -------------------------------------------------------------------------

    /// Lists states linked to `set_id`, ordered by `state_set_rel.sort ASC, states.id ASC`.
    pub fn list_states_in_set(&self, set_id: i64) -> Result<Vec<StateRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.code, s.name, s.desc, s.image, s.image_type, s.cube_mode, s.preset_key, s.create_time
             FROM states s
             INNER JOIN state_set_rel r ON r.state_id = s.id
             WHERE r.set_id = ?1
             ORDER BY r.sort ASC, s.id ASC",
        )?;
        let rows = stmt
            .query_map([set_id], row_to_state)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fetches a single state by ID.
    pub fn get_state(&self, state_id: i64) -> Result<Option<StateRecord>, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, code, name, desc, image, image_type, cube_mode, preset_key, create_time
                 FROM states
                 WHERE id = ?1",
                [state_id],
                row_to_state,
            )
            .optional()?;
        Ok(row)
    }

    /// Inserts a state, links it into every set in `set_ids`, and indexes it in `states_fts`.
    pub fn add_state(&mut self, state: &StateRecord, set_ids: &[i64]) -> Result<i64, StorageError> {
        let name = state.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "state name cannot be empty".into(),
            ));
        }
        let code = {
            let trimmed = state.code.trim();
            if trimmed.is_empty() {
                name
            } else {
                trimmed
            }
        };
        let (clean_image, clean_image_type) = sanitize_state_image(&state.image, state.image_type);
        let create_time = resolve_timestamp(&state.create_time);
        let preset_key = state
            .preset_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let tx = self.conn.transaction()?;
        let mut unique_sets = Vec::with_capacity(set_ids.len());
        let mut seen_sets = HashSet::new();
        for &set_id in set_ids {
            if !seen_sets.insert(set_id) {
                continue;
            }
            let set_mode = query_entity_mode_tx(&tx, ModeEntity::Set, set_id)?;
            if set_mode != state.cube_mode {
                return Err(StorageError::InvalidInput(format!(
                    "state cube_mode ({}) does not match target set {set_id} cube_mode ({set_mode})",
                    state.cube_mode
                )));
            }
            unique_sets.push(set_id);
        }

        tx.execute(
            "INSERT INTO states (code, name, desc, image, image_type, cube_mode, preset_key, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                code,
                name,
                state.desc.trim(),
                clean_image,
                clean_image_type.as_str(),
                state.cube_mode.as_str(),
                preset_key,
                create_time,
            ],
        )?;
        let state_id = tx.last_insert_rowid();

        for set_id in unique_sets {
            let next_sort: i64 = tx.query_row(
                "SELECT COALESCE(MAX(sort) + 1, 0) FROM state_set_rel WHERE set_id = ?1",
                [set_id],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO state_set_rel (state_id, set_id, sort, cube_mode)
                 VALUES (?1, ?2, ?3, ?4)",
                params![state_id, set_id, next_sort, state.cube_mode.as_str()],
            )?;
        }

        Self::sync_state_fts_tx(&tx, state_id)?;
        tx.commit()?;
        Ok(state_id)
    }

    /// Updates a state record and refreshes its `states_fts` index atomically.
    pub fn update_state(&mut self, state: &StateRecord) -> Result<(), StorageError> {
        let Some(id) = state.id else {
            return Err(StorageError::InvalidInput(
                "state.id is required for update".into(),
            ));
        };
        let name = state.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "state name cannot be empty".into(),
            ));
        }
        let code = {
            let trimmed = state.code.trim();
            if trimmed.is_empty() {
                name
            } else {
                trimmed
            }
        };
        let (clean_image, clean_image_type) = sanitize_state_image(&state.image, state.image_type);
        let preset_key = state
            .preset_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let tx = self.conn.transaction()?;
        let old_mode = query_entity_mode_tx(&tx, ModeEntity::State, id)?;
        if state.cube_mode != old_mode {
            let has_rels: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM state_set_rel WHERE state_id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            let has_formulas: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM formulas WHERE state_id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            if has_rels || has_formulas {
                return Err(StorageError::InvalidInput(format!(
                    "cannot change state {id} cube_mode from {old_mode} to {} while child relations or formulas exist",
                    state.cube_mode
                )));
            }
        }

        let affected = tx.execute(
            "UPDATE states
             SET code = ?1, name = ?2, desc = ?3, image = ?4, image_type = ?5,
                 cube_mode = ?6, preset_key = ?7
             WHERE id = ?8",
            params![
                code,
                name,
                state.desc.trim(),
                clean_image,
                clean_image_type.as_str(),
                state.cube_mode.as_str(),
                preset_key,
                id,
            ],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "state",
                id: id.to_string(),
            });
        }

        Self::sync_state_fts_tx(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds an existing state to `set_id` (no-op if already linked).
    pub fn add_state_to_set(&mut self, state_id: i64, set_id: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let set_mode = query_entity_mode_tx(&tx, ModeEntity::Set, set_id)?;
        let state_mode = query_entity_mode_tx(&tx, ModeEntity::State, state_id)?;
        if state_mode != set_mode {
            return Err(StorageError::InvalidInput(format!(
                "state {state_id} cube_mode ({state_mode}) does not match set {set_id} cube_mode ({set_mode})"
            )));
        }

        let next_sort: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort) + 1, 0) FROM state_set_rel WHERE set_id = ?1",
            [set_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO state_set_rel (state_id, set_id, sort, cube_mode)
             VALUES (?1, ?2, ?3, ?4)",
            params![state_id, set_id, next_sort, set_mode.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes `state_id` from a custom set without deleting the `states` row, other sets, or formulas.
    pub fn remove_state_from_set(
        &mut self,
        state_id: i64,
        set_id: i64,
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let entity_type: Option<String> = tx
            .query_row("SELECT type FROM sets WHERE id = ?1", [set_id], |row| {
                row.get(0)
            })
            .optional()?;

        let Some(raw_type) = entity_type else {
            return Err(StorageError::NotFound {
                entity: "set",
                id: set_id.to_string(),
            });
        };
        if raw_type.parse::<EntityType>()? == EntityType::BuiltIn {
            return Err(StorageError::Forbidden(
                "cannot remove state from built-in set; use delete_state_permanently".into(),
            ));
        }

        tx.execute(
            "DELETE FROM state_set_rel WHERE state_id = ?1 AND set_id = ?2",
            params![state_id, set_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Permanently deletes a state (cascading all `state_set_rel` and `formulas`) and removes its FTS5 row.
    pub fn delete_state_permanently(&mut self, state_id: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let affected = tx.execute("DELETE FROM states WHERE id = ?1", [state_id])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "state",
                id: state_id.to_string(),
            });
        }
        tx.execute("DELETE FROM states_fts WHERE state_id = ?1", [state_id])?;
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Formulas & Mastery Rollup
    // -------------------------------------------------------------------------

    /// Lists formulas attached to `state_id`, ordered by `sort ASC, id ASC`.
    pub fn list_formulas_for_state(
        &self,
        state_id: i64,
    ) -> Result<Vec<FormulaRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, state_id, content, formatted, hand, remark, mastered, is_scramble, sort, cube_mode, create_time
             FROM formulas
             WHERE state_id = ?1
             ORDER BY sort ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([state_id], row_to_formula)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Adds a formula to a state and updates `states_fts` atomically.
    pub fn add_formula(&mut self, formula: &FormulaRecord) -> Result<i64, StorageError> {
        let content = formula.content.trim();
        if content.is_empty() {
            return Err(StorageError::InvalidInput(
                "formula content cannot be empty".into(),
            ));
        }
        let formatted = if formula.formatted.trim().is_empty() {
            format_formula(content, formula.cube_mode)
        } else {
            format_formula(&formula.formatted, formula.cube_mode)
        };
        let create_time = resolve_timestamp(&formula.create_time);

        let tx = self.conn.transaction()?;
        let state_mode = query_entity_mode_tx(&tx, ModeEntity::State, formula.state_id)?;
        if formula.cube_mode != state_mode {
            return Err(StorageError::InvalidInput(format!(
                "formula cube_mode ({}) does not match parent state {} cube_mode ({state_mode})",
                formula.cube_mode, formula.state_id
            )));
        }
        tx.execute(
            "INSERT INTO formulas (
                state_id, content, formatted, hand, remark, mastered, is_scramble, sort, cube_mode, create_time
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                formula.state_id,
                content,
                formatted,
                formula.hand.as_str(),
                formula.remark.trim(),
                i64::from(formula.mastered),
                i64::from(formula.is_scramble),
                formula.sort,
                formula.cube_mode.as_str(),
                create_time,
            ],
        )?;
        let formula_id = tx.last_insert_rowid();
        Self::sync_state_fts_tx(&tx, formula.state_id)?;
        tx.commit()?;
        Ok(formula_id)
    }

    /// Updates an existing formula and refreshes `states_fts` atomically.
    pub fn update_formula(&mut self, formula: &FormulaRecord) -> Result<(), StorageError> {
        let Some(id) = formula.id else {
            return Err(StorageError::InvalidInput(
                "formula.id is required for update".into(),
            ));
        };
        let content = formula.content.trim();
        if content.is_empty() {
            return Err(StorageError::InvalidInput(
                "formula content cannot be empty".into(),
            ));
        }

        let tx = self.conn.transaction()?;
        let old_row: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT state_id, content, formatted FROM formulas WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((old_state_id, old_content, old_formatted)) = old_row else {
            return Err(StorageError::NotFound {
                entity: "formula",
                id: id.to_string(),
            });
        };

        let state_mode = query_entity_mode_tx(&tx, ModeEntity::State, formula.state_id)?;
        if formula.cube_mode != state_mode {
            return Err(StorageError::InvalidInput(format!(
                "formula cube_mode ({}) does not match parent state {} cube_mode ({state_mode})",
                formula.cube_mode, formula.state_id
            )));
        }

        let formatted = if formula.formatted.trim().is_empty()
            || (content != old_content.trim() && formula.formatted.trim() == old_formatted.trim())
        {
            format_formula(content, formula.cube_mode)
        } else {
            format_formula(&formula.formatted, formula.cube_mode)
        };

        tx.execute(
            "UPDATE formulas
             SET state_id = ?1, content = ?2, formatted = ?3, hand = ?4, remark = ?5,
                 mastered = ?6, is_scramble = ?7, sort = ?8, cube_mode = ?9
             WHERE id = ?10",
            params![
                formula.state_id,
                content,
                formatted,
                formula.hand.as_str(),
                formula.remark.trim(),
                i64::from(formula.mastered),
                i64::from(formula.is_scramble),
                formula.sort,
                formula.cube_mode.as_str(),
                id,
            ],
        )?;

        if old_state_id != formula.state_id {
            Self::sync_state_fts_tx(&tx, old_state_id)?;
        }
        Self::sync_state_fts_tx(&tx, formula.state_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a formula and updates `states_fts` atomically.
    pub fn delete_formula(&mut self, formula_id: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let state_id: Option<i64> = tx
            .query_row(
                "SELECT state_id FROM formulas WHERE id = ?1",
                [formula_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(state_id) = state_id else {
            return Err(StorageError::NotFound {
                entity: "formula",
                id: formula_id.to_string(),
            });
        };

        tx.execute("DELETE FROM formulas WHERE id = ?1", [formula_id])?;
        Self::sync_state_fts_tx(&tx, state_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Toggles `mastered` on a formula and returns the updated boolean value.
    pub fn toggle_formula_mastered(&mut self, formula_id: i64) -> Result<bool, StorageError> {
        let tx = self.conn.transaction()?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT mastered FROM formulas WHERE id = ?1",
                [formula_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Err(StorageError::NotFound {
                entity: "formula",
                id: formula_id.to_string(),
            });
        };

        let next = current == 0;
        tx.execute(
            "UPDATE formulas SET mastered = ?1 WHERE id = ?2",
            params![i64::from(next), formula_id],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// Returns `true` iff `state_id` has at least one non-scramble (`is_scramble = 0`) mastered formula.
    pub fn is_state_mastered(&self, state_id: i64) -> Result<bool, StorageError> {
        let mastered: bool = self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM formulas
                WHERE state_id = ?1 AND is_scramble = 0 AND mastered = 1
            )",
            [state_id],
            |row| row.get(0),
        )?;
        Ok(mastered)
    }

    /// Computes mastery counts and rounded percentage across all distinct states in `module_id`.
    pub fn module_progress(&self, module_id: i64) -> Result<ModuleProgress, StorageError> {
        let (total_i64, mastered_i64): (i64, i64) = self.conn.query_row(
            "SELECT
                COUNT(DISTINCT r.state_id),
                COUNT(DISTINCT CASE WHEN EXISTS (
                    SELECT 1 FROM formulas f
                    WHERE f.state_id = r.state_id AND f.is_scramble = 0 AND f.mastered = 1
                ) THEN r.state_id END)
             FROM state_set_rel r
             INNER JOIN sets s ON s.id = r.set_id
             WHERE s.module_id = ?1",
            [module_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
        let mastered = usize::try_from(mastered_i64.max(0)).unwrap_or(0);
        let percent = (mastered * 100 + total / 2)
            .checked_div(total)
            .map_or(0, |p| p.min(100) as u8);

        Ok(ModuleProgress {
            mastered,
            total,
            percent,
        })
    }

    // -------------------------------------------------------------------------
    // Custom Letter Images
    // -------------------------------------------------------------------------

    /// Inserts or updates a custom move-notation image override.
    /// Rejects `ImageType::Empty` and invalid/malicious payloads.
    pub fn upsert_letter_image(&mut self, record: &LetterImageRecord) -> Result<(), StorageError> {
        if record.image_type == ImageType::Empty {
            return Err(StorageError::InvalidInput(
                "letter image_type cannot be empty; expected svg, png, jpeg, or webp".into(),
            ));
        }
        let letter = record.letter.trim();
        if letter.is_empty() {
            return Err(StorageError::InvalidInput(
                "letter image letter token cannot be empty".into(),
            ));
        }

        let (clean_image, clean_type) =
            sanitize_image_payload(&record.image, record.image_type.as_str());
        if clean_type == ImageType::Empty || clean_image.is_empty() {
            return Err(StorageError::InvalidInput(
                "letter image payload is empty or failed sanitization".into(),
            ));
        }
        if clean_type != record.image_type {
            return Err(StorageError::InvalidInput(format!(
                "letter image payload type ({clean_type}) does not match declared type ({})",
                record.image_type
            )));
        }

        let key = if record.key.trim().is_empty() {
            format!("{}_{}", record.mode.as_str(), letter)
        } else {
            record.key.trim().to_string()
        };
        let update_time = resolve_timestamp(&record.update_time);

        self.conn.execute(
            "INSERT INTO letter_images (key, mode, letter, image, image_type, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(key) DO UPDATE SET
                 mode = excluded.mode,
                 letter = excluded.letter,
                 image = excluded.image,
                 image_type = excluded.image_type,
                 update_time = excluded.update_time",
            params![
                key,
                record.mode.as_str(),
                letter,
                clean_image,
                clean_type.as_str(),
                update_time,
            ],
        )?;
        Ok(())
    }

    /// Lists custom letter images, optionally filtered by [`CubeMode`].
    pub fn list_letter_images(
        &self,
        mode: Option<CubeMode>,
    ) -> Result<Vec<LetterImageRecord>, StorageError> {
        let mut rows = Vec::new();
        match mode {
            Some(m) => {
                let mut stmt = self.conn.prepare(
                    "SELECT key, mode, letter, image, image_type, update_time
                     FROM letter_images
                     WHERE mode = ?1
                     ORDER BY mode ASC, letter ASC, key ASC",
                )?;
                let mapped = stmt.query_map([m.as_str()], row_to_letter_image)?;
                for item in mapped {
                    rows.push(item?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(
                    "SELECT key, mode, letter, image, image_type, update_time
                     FROM letter_images
                     ORDER BY mode ASC, letter ASC, key ASC",
                )?;
                let mapped = stmt.query_map([], row_to_letter_image)?;
                for item in mapped {
                    rows.push(item?);
                }
            }
        }
        Ok(rows)
    }

    /// Deletes a custom letter image override by key.
    pub fn delete_letter_image(&mut self, key: &str) -> Result<(), StorageError> {
        let affected = self
            .conn
            .execute("DELETE FROM letter_images WHERE key = ?1", [key])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "letter_image",
                id: key.to_string(),
            });
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Timer Solves
    // -------------------------------------------------------------------------

    /// Persists a timer solve record and returns its generated ID.
    pub fn add_timer_solve(&mut self, solve: &SolveRecord) -> Result<i64, StorageError> {
        let time_ms = i64::try_from(solve.time_ms)
            .map_err(|_| StorageError::InvalidInput("solve time_ms exceeds i64::MAX".into()))?;
        let created_at = resolve_timestamp(&solve.created_at);
        let source = solve.source.map(|s| s.as_str());

        self.conn.execute(
            "INSERT INTO timer_solves (cube_mode, time_ms, penalty, scramble, solution, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                solve.cube_mode.as_str(),
                time_ms,
                solve.penalty.as_str(),
                solve.scramble.trim(),
                solve.solution.as_deref(),
                source,
                created_at,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Lists timer solves for `mode` ordered newest-first (`created_at DESC, id DESC`).
    pub fn list_timer_solves(&self, mode: CubeMode) -> Result<Vec<SolveRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, cube_mode, time_ms, penalty, scramble, solution, source, created_at
             FROM timer_solves
             WHERE cube_mode = ?1
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt
            .query_map([mode.as_str()], row_to_solve)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Updates the WCA penalty (`ok`, `+2`, `DNF`) on a recorded solve.
    pub fn update_timer_solve_penalty(
        &mut self,
        solve_id: i64,
        penalty: SolvePenalty,
    ) -> Result<(), StorageError> {
        let affected = self.conn.execute(
            "UPDATE timer_solves SET penalty = ?1 WHERE id = ?2",
            params![penalty.as_str(), solve_id],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "timer_solve",
                id: solve_id.to_string(),
            });
        }
        Ok(())
    }

    /// Deletes a recorded timer solve by ID.
    pub fn delete_timer_solve(&mut self, solve_id: i64) -> Result<(), StorageError> {
        let affected = self
            .conn
            .execute("DELETE FROM timer_solves WHERE id = ?1", [solve_id])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "timer_solve",
                id: solve_id.to_string(),
            });
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Settings & Backups
    // -------------------------------------------------------------------------

    /// Reads a setting value by key.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, StorageError> {
        let val = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(val)
    }

    /// Upserts a persistent key-value setting.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<(), StorageError> {
        if key.trim().is_empty() {
            return Err(StorageError::InvalidInput(
                "setting key cannot be empty".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Inserts a backup snapshot record and returns its generated ID.
    pub fn add_backup(&mut self, backup: &BackupRecord) -> Result<i64, StorageError> {
        let name = backup.name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidInput(
                "backup name cannot be empty".into(),
            ));
        }
        let created_at = resolve_timestamp(&backup.created_at);
        self.conn.execute(
            "INSERT INTO backups (name, note, data_json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![name, backup.note.trim(), backup.data_json, created_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Lists saved backup snapshots ordered newest-first.
    pub fn list_backups(&self) -> Result<Vec<BackupRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, note, data_json, created_at
             FROM backups
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt
            .query_map([], row_to_backup)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Deletes a backup snapshot by ID.
    pub fn delete_backup(&mut self, backup_id: i64) -> Result<(), StorageError> {
        let affected = self
            .conn
            .execute("DELETE FROM backups WHERE id = ?1", [backup_id])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "backup",
                id: backup_id.to_string(),
            });
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // FTS5 Full-Text Search
    // -------------------------------------------------------------------------

    /// Searches states across `code`, `name`, `desc`, and `formulas_text` using FTS5
    /// with safe query escaping, apostrophe-aware move precision, and CJK substring fallback.
    pub fn search_states_fts(
        &self,
        mode: Option<CubeMode>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let fts_query = escape_fts5_query(trimmed);
        if fts_query.is_empty() {
            return Ok(Vec::new());
        }

        let apostrophe_segments = extract_apostrophe_segments(trimmed);
        let mut fts_sql = String::from(
            "SELECT
                s.id,
                s.cube_mode,
                s.code,
                s.name,
                s.desc,
                COALESCE(fts.formulas_text, ''),
                EXISTS (
                    SELECT 1 FROM formulas fm
                    WHERE fm.state_id = s.id AND fm.is_scramble = 0 AND fm.mastered = 1
                ) AS mastered
             FROM states_fts fts
             INNER JOIN states s ON s.id = fts.state_id
             WHERE states_fts MATCH ?",
        );

        let mut bind_values: Vec<Value> = vec![Value::Text(fts_query)];
        if let Some(m) = mode {
            fts_sql.push_str(" AND s.cube_mode = ?");
            bind_values.push(Value::Text(m.as_str().to_string()));
        }
        append_apostrophe_like_clauses(&mut fts_sql, &mut bind_values, &apostrophe_segments);
        fts_sql.push_str(" ORDER BY bm25(states_fts), s.id ASC LIMIT ?");
        bind_values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));

        let mut stmt = self.conn.prepare(&fts_sql)?;
        let fts_hits = stmt
            .query_map(params_from_iter(bind_values), row_to_search_hit)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut results = Vec::new();
        let mut seen_ids = HashSet::new();

        for hit in fts_hits {
            if seen_ids.insert(hit.state_id) {
                results.push(hit);
                if results.len() >= limit {
                    return Ok(results);
                }
            }
        }

        // SQLite's unicode61 tokenizer treats contiguous CJK runs (e.g. "层先十字") as a single
        // token, so non-prefix substrings like "十字" need a parameterized LIKE supplement.
        if contains_cjk(trimmed) && results.len() < limit {
            let like_hits = self.search_states_like_supplement(mode, trimmed, limit)?;
            for hit in like_hits {
                if seen_ids.insert(hit.state_id) {
                    results.push(hit);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
        }

        Ok(results)
    }

    fn search_states_like_supplement(
        &self,
        mode: Option<CubeMode>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StorageError> {
        let terms = extract_like_supplement_terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut sql = String::from(
            "SELECT
                s.id,
                s.cube_mode,
                s.code,
                s.name,
                s.desc,
                COALESCE(fts.formulas_text, ''),
                EXISTS (
                    SELECT 1 FROM formulas fm
                    WHERE fm.state_id = s.id AND fm.is_scramble = 0 AND fm.mastered = 1
                ) AS mastered
             FROM states s
             LEFT JOIN states_fts fts ON fts.state_id = s.id
             WHERE 1=1",
        );

        let mut bind_values: Vec<Value> = Vec::new();
        if let Some(m) = mode {
            sql.push_str(" AND s.cube_mode = ?");
            bind_values.push(Value::Text(m.as_str().to_string()));
        }

        append_apostrophe_like_clauses(&mut sql, &mut bind_values, &terms);

        sql.push_str(" ORDER BY s.id ASC LIMIT ?");
        bind_values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(bind_values), row_to_search_hit)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// Escapes arbitrary user search text into safe FTS5 `"token"*` prefix clauses.
///
/// Neutralizes FTS5 operators (`OR`, `AND`, `NOT`, `NEAR`), quotes (`"`, `'`),
/// wildcards (`*`), negation (`-`), boost (`^`), column filters (`:`), parentheses,
/// and NUL bytes so no input can trigger an FTS5 syntax error.
pub fn escape_fts5_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter_map(|token| {
            let clean = token.replace('\0', "");
            if clean.is_empty() {
                None
            } else {
                let escaped = clean.replace('"', "\"\"");
                Some(format!("\"{escaped}\"*"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|ch| {
        matches!(
            ch as u32,
            0x4E00..=0x9FFF
                | 0x3400..=0x4DBF
                | 0x20000..=0x2A6DF
                | 0xF900..=0xFAFF
                | 0x3000..=0x303F
                | 0xFF00..=0xFFEF
        )
    })
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn normalize_apostrophes_lower(raw: &str) -> String {
    raw.chars()
        .map(|ch| match ch {
            '’' | '‘' => '\'',
            other => other,
        })
        .collect::<String>()
        .to_lowercase()
}

fn append_apostrophe_like_clauses(
    sql: &mut String,
    bind_values: &mut Vec<Value>,
    terms: &[String],
) {
    for term in terms {
        let escaped = escape_like_pattern(term);
        sql.push_str(
            " AND LOWER(REPLACE(REPLACE(s.code || ' ' || s.name || ' ' || s.desc || ' ' || COALESCE(fts.formulas_text, ''), '’', ''''), '‘', '''')) LIKE ? ESCAPE '\\'",
        );
        bind_values.push(Value::Text(format!("%{escaped}%")));
    }
}

fn push_unique_term(out: &mut Vec<String>, term: String) {
    if !term.is_empty() && !out.contains(&term) {
        out.push(term);
    }
}

fn push_apostrophe_segments(norm_tok: &str, out: &mut Vec<String>, include_tail: bool) {
    // Extract each `'`-terminated segment (e.g. "r'u2" -> "r'") so spaceless cube
    // queries match space-formatted formulas while rejecting plain "r" without prime.
    let mut start = 0;
    for (idx, _) in norm_tok.match_indices('\'') {
        let end = idx + 1;
        push_unique_term(out, norm_tok[start..end].to_string());
        start = end;
    }
    if include_tail && start < norm_tok.len() {
        push_unique_term(out, norm_tok[start..].to_string());
    }
}

fn extract_apostrophe_segments(query: &str) -> Vec<String> {
    let mut segments = Vec::new();
    for token in query.split_whitespace() {
        let norm_tok = normalize_apostrophes_lower(token);
        if norm_tok.contains('\'') {
            push_apostrophe_segments(&norm_tok, &mut segments, false);
        }
    }
    segments
}

fn extract_like_supplement_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    for token in query.split_whitespace() {
        let norm_tok = normalize_apostrophes_lower(token);
        if norm_tok.contains('\'') {
            push_apostrophe_segments(&norm_tok, &mut terms, true);
        } else {
            push_unique_term(&mut terms, norm_tok);
        }
    }
    terms
}

pub(crate) fn sanitize_optional_svg(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    sanitize_svg(trimmed)
}

fn sanitize_state_image(image: &str, image_type: ImageType) -> (String, ImageType) {
    let trimmed = image.trim();
    if trimmed.is_empty() || image_type == ImageType::Empty {
        return (String::new(), ImageType::Empty);
    }
    sanitize_image_payload(trimmed, image_type.as_str())
}

fn normalize_color(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "#0EA5E9".to_string()
    } else {
        trimmed.to_string()
    }
}

fn resolve_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Storage::now_iso()
    } else {
        trimmed.to_string()
    }
}

#[derive(Clone, Copy)]
enum ModeEntity {
    Module,
    Set,
    State,
}

fn query_entity_mode_tx(
    tx: &Transaction<'_>,
    entity: ModeEntity,
    id: i64,
) -> Result<CubeMode, StorageError> {
    let (sql, label) = match entity {
        ModeEntity::Module => ("SELECT cube_mode FROM modules WHERE id = ?1", "module"),
        ModeEntity::Set => ("SELECT cube_mode FROM sets WHERE id = ?1", "set"),
        ModeEntity::State => ("SELECT cube_mode FROM states WHERE id = ?1", "state"),
    };
    let raw: Option<String> = tx.query_row(sql, [id], |row| row.get(0)).optional()?;
    let Some(raw) = raw else {
        return Err(StorageError::NotFound {
            entity: label,
            id: id.to_string(),
        });
    };
    Ok(raw.parse()?)
}

pub(crate) fn parse_enum_col<T>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let raw: String = row.get(idx)?;
    raw.parse::<T>().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(err))
    })
}

pub(crate) fn row_to_module(row: &Row<'_>) -> rusqlite::Result<ModuleRecord> {
    Ok(ModuleRecord {
        id: Some(row.get(0)?),
        name: row.get(1)?,
        desc: row.get(2)?,
        entity_type: parse_enum_col(row, 3)?,
        sort: row.get(4)?,
        cube_mode: parse_enum_col(row, 5)?,
        color: row.get(6)?,
        folder: row.get(7)?,
        icon_svg: row.get(8)?,
        create_time: row.get(9)?,
    })
}

pub(crate) fn row_to_set(row: &Row<'_>) -> rusqlite::Result<SetRecord> {
    Ok(SetRecord {
        id: Some(row.get(0)?),
        module_id: row.get(1)?,
        name: row.get(2)?,
        desc: row.get(3)?,
        entity_type: parse_enum_col(row, 4)?,
        sort: row.get(5)?,
        cube_mode: parse_enum_col(row, 6)?,
        create_time: row.get(7)?,
    })
}

pub(crate) fn row_to_state(row: &Row<'_>) -> rusqlite::Result<StateRecord> {
    Ok(StateRecord {
        id: Some(row.get(0)?),
        code: row.get(1)?,
        name: row.get(2)?,
        desc: row.get(3)?,
        image: row.get(4)?,
        image_type: parse_enum_col(row, 5)?,
        cube_mode: parse_enum_col(row, 6)?,
        preset_key: row.get(7)?,
        create_time: row.get(8)?,
    })
}

pub(crate) fn row_to_formula(row: &Row<'_>) -> rusqlite::Result<FormulaRecord> {
    Ok(FormulaRecord {
        id: Some(row.get(0)?),
        state_id: row.get(1)?,
        content: row.get(2)?,
        formatted: row.get(3)?,
        hand: parse_enum_col(row, 4)?,
        remark: row.get(5)?,
        mastered: row.get::<_, i64>(6)? != 0,
        is_scramble: row.get::<_, i64>(7)? != 0,
        sort: row.get(8)?,
        cube_mode: parse_enum_col(row, 9)?,
        create_time: row.get(10)?,
    })
}

pub(crate) fn row_to_letter_image(row: &Row<'_>) -> rusqlite::Result<LetterImageRecord> {
    Ok(LetterImageRecord {
        key: row.get(0)?,
        mode: parse_enum_col(row, 1)?,
        letter: row.get(2)?,
        image: row.get(3)?,
        image_type: parse_enum_col(row, 4)?,
        update_time: row.get(5)?,
    })
}

fn row_to_solve(row: &Row<'_>) -> rusqlite::Result<SolveRecord> {
    let time_ms_raw: i64 = row.get(2)?;
    let time_ms = u64::try_from(time_ms_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let source_raw: Option<String> = row.get(6)?;
    let source = match source_raw {
        Some(raw) if !raw.trim().is_empty() => Some(raw.parse::<SolveSource>().map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(err))
        })?),
        _ => None,
    };

    Ok(SolveRecord {
        id: Some(row.get(0)?),
        cube_mode: parse_enum_col(row, 1)?,
        time_ms,
        penalty: parse_enum_col(row, 3)?,
        scramble: row.get(4)?,
        solution: row.get(5)?,
        source,
        created_at: row.get(7)?,
    })
}

fn row_to_backup(row: &Row<'_>) -> rusqlite::Result<BackupRecord> {
    Ok(BackupRecord {
        id: Some(row.get(0)?),
        name: row.get(1)?,
        note: row.get(2)?,
        data_json: row.get(3)?,
        created_at: row.get(4)?,
    })
}

fn row_to_search_hit(row: &Row<'_>) -> rusqlite::Result<SearchHit> {
    Ok(SearchHit {
        state_id: row.get(0)?,
        cube_mode: parse_enum_col(row, 1)?,
        code: row.get(2)?,
        name: row.get(3)?,
        desc: row.get(4)?,
        formulas_text: row.get(5)?,
        mastered: row.get::<_, i64>(6)? != 0,
    })
}
