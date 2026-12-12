//! Non-destructive, idempotent 344-case preset pack seeding.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension, Transaction};
use sumo_core::cube::moves::format_formula;
use sumo_core::domain::{CubeMode, EntityType, GripHand, PresetModuleSeed};
use sumo_core::legend::svg_sanitizer::sanitize_image_payload;
use sumo_core::presets::load_preset_pack;

use crate::repo::{sanitize_optional_svg, Storage, StorageError};

/// Summary counts produced by [`Storage::seed_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeedReport {
    pub added_modules: usize,
    pub added_sets: usize,
    pub added_states: usize,
    pub added_formulas: usize,
    pub version_updated: bool,
}

struct ExistingModuleRow {
    id: i64,
    name: String,
    entity_type: String,
    sort: i64,
    folder: Option<String>,
}

struct ExistingSetRow {
    id: i64,
    name: String,
    entity_type: String,
}

impl Storage {
    /// Seeds built-in preset modules, sets, states, and formulas for `mode`.
    ///
    /// This operation is atomic, idempotent, and non-destructive:
    /// - Checks `preset_version_<mode>` in `settings` and existing `modules` count.
    /// - Skips states whose `preset_key` already exists, preserving user edits,
    ///   `mastered` flags, remarks, and custom formulas.
    /// - Rebuilds `states_fts` before committing whenever new states are inserted.
    pub fn seed_mode(&mut self, mode: CubeMode) -> Result<SeedReport, StorageError> {
        let pack = load_preset_pack(mode);
        if pack.version.trim().is_empty() || pack.modules.is_empty() {
            return Err(StorageError::InvalidInput(format!(
                "preset pack for mode {mode} is empty or invalid"
            )));
        }

        let version_key = format!("preset_version_{}", mode.as_str());
        let ts = Self::now_iso();
        let tx = self.conn_mut().transaction()?;

        let existing_module_count: i64 = tx.query_row(
            "SELECT COUNT(1) FROM modules WHERE cube_mode = ?1 AND type = 'builtIn'",
            [mode.as_str()],
            |row| row.get(0),
        )?;
        let current_version: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [&version_key],
                |row| row.get(0),
            )
            .optional()?;

        if existing_module_count > 0 && current_version.as_deref() == Some(pack.version.as_str()) {
            return Ok(SeedReport::default());
        }

        let existing_modules = load_existing_modules_tx(&tx, mode)?;
        let mut existing_preset_keys = load_existing_preset_keys_tx(&tx)?;
        let mut report = SeedReport::default();

        for (m_idx, mod_seed) in pack.modules.iter().enumerate() {
            let mod_sort = i64::try_from(m_idx).unwrap_or(i64::MAX);
            let module_id = ensure_builtin_module_tx(
                &tx,
                &existing_modules,
                mod_seed,
                mode,
                mod_sort,
                &ts,
                &mut report,
            )?;

            let (all_set_id, group_set_map) =
                ensure_module_sets_tx(&tx, module_id, mod_seed, mode, &ts, &mut report)?;

            let mut next_all_sort: i64 = tx.query_row(
                "SELECT COALESCE(MAX(sort) + 1, 0) FROM state_set_rel WHERE set_id = ?1",
                [all_set_id],
                |row| row.get(0),
            )?;
            let mut next_group_sorts: HashMap<i64, i64> = HashMap::new();

            for st_seed in &mod_seed.states {
                let preset_key = st_seed.preset_key.trim();
                if preset_key.is_empty() || existing_preset_keys.contains(preset_key) {
                    continue;
                }

                let state_id = insert_preset_state_tx(&tx, st_seed, mode, &ts)?;
                existing_preset_keys.insert(preset_key.to_string());
                report.added_states += 1;

                tx.execute(
                    "INSERT OR IGNORE INTO state_set_rel (state_id, set_id, sort, cube_mode)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![state_id, all_set_id, next_all_sort, mode.as_str()],
                )?;
                next_all_sort += 1;

                if let Some(&group_set_id) = group_set_map.get(&st_seed.group) {
                    let g_sort = match next_group_sorts.get(&group_set_id).copied() {
                        Some(val) => val,
                        None => tx.query_row(
                            "SELECT COALESCE(MAX(sort) + 1, 0) FROM state_set_rel WHERE set_id = ?1",
                            [group_set_id],
                            |row| row.get(0),
                        )?,
                    };
                    tx.execute(
                        "INSERT OR IGNORE INTO state_set_rel (state_id, set_id, sort, cube_mode)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![state_id, group_set_id, g_sort, mode.as_str()],
                    )?;
                    next_group_sorts.insert(group_set_id, g_sort + 1);
                }

                for (f_idx, f_seed) in st_seed.formulas.iter().enumerate() {
                    let content = f_seed.content.trim();
                    let formatted = format_formula(content, mode);
                    let hand = f_seed.hand.unwrap_or(GripHand::Middle);
                    let remark = f_seed.remark.as_deref().unwrap_or("").trim();
                    let is_scramble = i64::from(f_seed.is_scramble.unwrap_or(false));
                    let f_sort = i64::try_from(f_idx).unwrap_or(i64::MAX);

                    tx.execute(
                        "INSERT INTO formulas (
                            state_id, content, formatted, hand, remark, mastered, is_scramble, sort, cube_mode, create_time
                         ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9)",
                        params![
                            state_id,
                            content,
                            formatted,
                            hand.as_str(),
                            remark,
                            is_scramble,
                            f_sort,
                            mode.as_str(),
                            ts,
                        ],
                    )?;
                    report.added_formulas += 1;
                }
            }
        }

        if report.added_states > 0 {
            Self::rebuild_all_fts_tx(&tx)?;
        }

        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![version_key, pack.version],
        )?;
        report.version_updated = current_version.as_deref() != Some(pack.version.as_str());

        tx.commit()?;
        Ok(report)
    }
}

fn load_existing_modules_tx(
    tx: &Transaction<'_>,
    mode: CubeMode,
) -> Result<Vec<ExistingModuleRow>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, name, type, sort, folder
         FROM modules
         WHERE cube_mode = ?1
         ORDER BY sort ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([mode.as_str()], |row| {
            Ok(ExistingModuleRow {
                id: row.get(0)?,
                name: row.get(1)?,
                entity_type: row.get(2)?,
                sort: row.get(3)?,
                folder: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn load_existing_preset_keys_tx(tx: &Transaction<'_>) -> Result<HashSet<String>, StorageError> {
    let mut stmt = tx.prepare("SELECT preset_key FROM states WHERE preset_key IS NOT NULL")?;
    let keys = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(keys)
}

fn ensure_builtin_module_tx(
    tx: &Transaction<'_>,
    existing_modules: &[ExistingModuleRow],
    mod_seed: &PresetModuleSeed,
    mode: CubeMode,
    mod_sort: i64,
    ts: &str,
    report: &mut SeedReport,
) -> Result<i64, StorageError> {
    let target_folder = mod_seed
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(found) = existing_modules
        .iter()
        .find(|m| m.name == mod_seed.name && m.entity_type == EntityType::BuiltIn.as_str())
    {
        if found.folder.as_deref() != target_folder || found.sort != mod_sort {
            tx.execute(
                "UPDATE modules SET folder = ?1, sort = ?2 WHERE id = ?3",
                params![target_folder, mod_sort, found.id],
            )?;
        }
        return Ok(found.id);
    }

    let clean_icon = sanitize_optional_svg(Some(mod_seed.icon_svg.as_str()));
    let color = {
        let trimmed = mod_seed.color.trim();
        if trimmed.is_empty() {
            "#0EA5E9"
        } else {
            trimmed
        }
    };

    tx.execute(
        "INSERT INTO modules (name, desc, type, sort, cube_mode, color, folder, icon_svg, create_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            mod_seed.name.trim(),
            mod_seed.desc.trim(),
            EntityType::BuiltIn.as_str(),
            mod_sort,
            mode.as_str(),
            color,
            target_folder,
            clean_icon,
            ts,
        ],
    )?;
    report.added_modules += 1;
    Ok(tx.last_insert_rowid())
}

fn ensure_module_sets_tx(
    tx: &Transaction<'_>,
    module_id: i64,
    mod_seed: &PresetModuleSeed,
    mode: CubeMode,
    ts: &str,
    report: &mut SeedReport,
) -> Result<(i64, HashMap<String, i64>), StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, name, type
         FROM sets
         WHERE module_id = ?1
         ORDER BY sort ASC, id ASC",
    )?;
    let existing_sets = stmt
        .query_map([module_id], |row| {
            Ok(ExistingSetRow {
                id: row.get(0)?,
                name: row.get(1)?,
                entity_type: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let all_set_id = if let Some(found) = existing_sets
        .iter()
        .find(|s| s.entity_type == EntityType::BuiltIn.as_str() || s.name == "全部状态")
    {
        found.id
    } else {
        tx.execute(
            "INSERT INTO sets (module_id, name, desc, type, sort, cube_mode, create_time)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            params![
                module_id,
                "全部状态",
                format!("{} 模块下的全部状态", mod_seed.name),
                EntityType::BuiltIn.as_str(),
                mode.as_str(),
                ts,
            ],
        )?;
        report.added_sets += 1;
        tx.last_insert_rowid()
    };

    let mut next_sort: i64 = tx.query_row(
        "SELECT COALESCE(MAX(sort) + 1, 1) FROM sets WHERE module_id = ?1",
        [module_id],
        |row| row.get(0),
    )?;
    let mut group_set_map = HashMap::new();

    for group_name in &mod_seed.groups {
        if let Some(found) = existing_sets.iter().find(|s| s.name == *group_name) {
            group_set_map.insert(group_name.clone(), found.id);
        } else {
            tx.execute(
                "INSERT INTO sets (module_id, name, desc, type, sort, cube_mode, create_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    module_id,
                    group_name,
                    format!("{} · {}", mod_seed.name, group_name),
                    EntityType::Custom.as_str(),
                    next_sort,
                    mode.as_str(),
                    ts,
                ],
            )?;
            let new_set_id = tx.last_insert_rowid();
            group_set_map.insert(group_name.clone(), new_set_id);
            next_sort += 1;
            report.added_sets += 1;
        }
    }

    Ok((all_set_id, group_set_map))
}

fn insert_preset_state_tx(
    tx: &Transaction<'_>,
    st_seed: &sumo_core::domain::PresetStateSeed,
    mode: CubeMode,
    ts: &str,
) -> Result<i64, StorageError> {
    let name = st_seed.name.trim();
    let code = {
        let trimmed = st_seed.code.trim();
        if trimmed.is_empty() {
            name
        } else {
            trimmed
        }
    };
    let (clean_image, clean_image_type) = sanitize_image_payload(&st_seed.image_svg, "svg");

    tx.execute(
        "INSERT INTO states (code, name, desc, image, image_type, cube_mode, preset_key, create_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            code,
            name,
            st_seed.desc.trim(),
            clean_image,
            clean_image_type.as_str(),
            mode.as_str(),
            st_seed.preset_key.trim(),
            ts,
        ],
    )?;
    Ok(tx.last_insert_rowid())
}
