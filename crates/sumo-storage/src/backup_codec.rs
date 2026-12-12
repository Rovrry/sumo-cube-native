//! JSON backup export/import (`ExportPayloadV1` + legacy flat CubeBase JSON) and local snapshots.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use rusqlite::{params, Connection, Transaction};
use serde_json::{Map, Value};
use sumo_core::cube::moves::format_formula;
use sumo_core::domain::{
    BackupRecord, CubeMode, EntityType, ExportDataV1, ExportPayloadV1, FormulaRecord, GripHand,
    ImageType, LetterImageRecord, ModuleRecord, SetRecord, StateRecord, StateSetRelRecord,
};
use sumo_core::legend::svg_sanitizer::sanitize_image_payload;

use crate::repo::{
    parse_enum_col, row_to_formula, row_to_letter_image, row_to_module, row_to_set, row_to_state,
    sanitize_optional_svg, Storage, StorageError,
};

/// Result returned by [`Storage::import_data_json_with_snapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportReport {
    pub snapshot_id: i64,
    pub imported_states: usize,
    pub legacy_adapted: bool,
}

struct NormalizedBackupData {
    modules: Vec<(i64, ModuleRecord)>,
    sets: Vec<(i64, SetRecord)>,
    states: Vec<(i64, StateRecord)>,
    rels: Vec<(i64, StateSetRelRecord)>,
    formulas: Vec<(i64, FormulaRecord)>,
    letter_images: Vec<LetterImageRecord>,
}

impl Storage {
    /// Exports all 6 domain tables (`modules`, `sets`, `states`, `state_set_rel`, `formulas`,
    /// `letter_images`) into standard pretty-printed `ExportPayloadV1` JSON (`schemaVersion: 1`,
    /// `app: "cubebase-linux"`).
    pub fn export_all_data_json(&self) -> Result<String, StorageError> {
        let payload = export_payload_from_conn(self.conn())?;
        Ok(serde_json::to_string_pretty(&payload)?)
    }

    /// Captures a local snapshot of all 6 domain tables in `backups` and returns its ID.
    pub fn create_local_snapshot(&mut self, name: &str, note: &str) -> Result<i64, StorageError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(StorageError::InvalidInput(
                "backup name cannot be empty".into(),
            ));
        }
        let data_json = self.export_all_data_json()?;
        self.add_backup(&BackupRecord {
            id: None,
            name: trimmed_name.to_string(),
            note: note.trim().to_string(),
            data_json,
            created_at: Self::now_iso(),
        })
    }

    /// Parses and validates an `ExportPayloadV1` or legacy flat CubeBase JSON backup, automatically
    /// creates a pre-import safety snapshot in `backups`, and atomically replaces all 6 domain tables
    /// plus `states_fts` inside a single SQLite transaction.
    ///
    /// Invalid or empty payloads fail before creating any snapshot or mutating the database.
    pub fn import_data_json_with_snapshot(
        &mut self,
        raw_json: &str,
    ) -> Result<ImportReport, StorageError> {
        let parsed: Value = serde_json::from_str(raw_json)?;
        let Some(root_obj) = parsed.as_object() else {
            return Err(StorageError::InvalidInput("导入数据结构无效".into()));
        };

        let (is_v1, source_obj) = match (
            root_obj.get("schemaVersion").and_then(Value::as_u64),
            root_obj.get("data").and_then(Value::as_object),
        ) {
            (Some(1), Some(data_obj)) => (true, data_obj),
            _ => (false, root_obj),
        };
        let legacy_adapted = !is_v1;

        let ts = Self::now_iso();
        let normalized = parse_and_normalize_backup(source_obj, &ts)?;
        let imported_states = normalized.states.len();

        let tx = self.conn_mut().transaction()?;

        let snapshot_payload = export_payload_from_conn(&tx)?;
        let snapshot_json = serde_json::to_string_pretty(&snapshot_payload)?;
        let snapshot_name = format!(
            "导入前自动快照 {}",
            Utc::now().format("%Y-%m-%d %H:%M:%S UTC")
        );
        let snapshot_note = if legacy_adapted {
            "导入兼容备份前自动保存"
        } else {
            "导入备份前自动保存"
        };
        tx.execute(
            "INSERT INTO backups (name, note, data_json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![snapshot_name, snapshot_note, snapshot_json, ts],
        )?;
        let snapshot_id = tx.last_insert_rowid();

        replace_domain_tables_tx(&tx, &normalized)?;
        Self::rebuild_all_fts_tx(&tx)?;
        tx.commit()?;

        Ok(ImportReport {
            snapshot_id,
            imported_states,
            legacy_adapted,
        })
    }
}

fn export_payload_from_conn(conn: &Connection) -> Result<ExportPayloadV1, StorageError> {
    let mut mod_stmt = conn.prepare(
        "SELECT id, name, desc, type, sort, cube_mode, color, folder, icon_svg, create_time
         FROM modules
         ORDER BY id ASC",
    )?;
    let modules = mod_stmt
        .query_map([], row_to_module)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(mod_stmt);

    let mut set_stmt = conn.prepare(
        "SELECT id, module_id, name, desc, type, sort, cube_mode, create_time
         FROM sets
         ORDER BY id ASC",
    )?;
    let sets = set_stmt
        .query_map([], row_to_set)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(set_stmt);

    let mut state_stmt = conn.prepare(
        "SELECT id, code, name, desc, image, image_type, cube_mode, preset_key, create_time
         FROM states
         ORDER BY id ASC",
    )?;
    let states = state_stmt
        .query_map([], row_to_state)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(state_stmt);

    let mut rel_stmt = conn.prepare(
        "SELECT id, state_id, set_id, sort, cube_mode
         FROM state_set_rel
         ORDER BY id ASC",
    )?;
    let state_set_rel = rel_stmt
        .query_map([], |row| {
            Ok(StateSetRelRecord {
                id: Some(row.get(0)?),
                state_id: row.get(1)?,
                set_id: row.get(2)?,
                sort: row.get(3)?,
                cube_mode: parse_enum_col(row, 4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(rel_stmt);

    let mut formula_stmt = conn.prepare(
        "SELECT id, state_id, content, formatted, hand, remark, mastered, is_scramble, sort, cube_mode, create_time
         FROM formulas
         ORDER BY id ASC",
    )?;
    let formulas = formula_stmt
        .query_map([], row_to_formula)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(formula_stmt);

    let mut letter_stmt = conn.prepare(
        "SELECT key, mode, letter, image, image_type, update_time
         FROM letter_images
         ORDER BY mode ASC, letter ASC, key ASC",
    )?;
    let letter_images = letter_stmt
        .query_map([], row_to_letter_image)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(letter_stmt);

    Ok(ExportPayloadV1 {
        schema_version: 1,
        app: "cubebase-linux".to_string(),
        exported_at: Storage::now_iso(),
        data: ExportDataV1 {
            modules,
            sets,
            states,
            state_set_rel,
            formulas,
            letter_images,
        },
    })
}

fn parse_and_normalize_backup(
    source: &Map<String, Value>,
    ts: &str,
) -> Result<NormalizedBackupData, StorageError> {
    let raw_modules = array_field(source, "modules", "modules");
    let raw_sets = array_field(source, "sets", "sets");
    let raw_states = array_field(source, "states", "states");
    let raw_rels = array_field(source, "stateSetRel", "state_set_rel");
    let raw_formulas = array_field(source, "formulas", "formulas");
    let raw_letters = array_field(source, "letterImages", "letter_images");

    if raw_modules.is_empty() && raw_states.is_empty() {
        return Err(StorageError::InvalidInput(
            "备份文件中未检测到有效的模块或状态数据".into(),
        ));
    }

    let modules = normalize_modules(raw_modules, ts)?;
    let valid_module_ids: HashSet<i64> = modules.iter().map(|(id, _)| *id).collect();

    let sets = normalize_sets(raw_sets, &valid_module_ids, ts)?;
    let valid_set_ids: HashSet<i64> = sets.iter().map(|(id, _)| *id).collect();

    let states = normalize_states(raw_states, ts)?;
    let valid_state_ids: HashSet<i64> = states.iter().map(|(id, _)| *id).collect();

    let rels = normalize_rels(raw_rels, &valid_state_ids, &valid_set_ids)?;
    let formulas = normalize_formulas(raw_formulas, &valid_state_ids, ts)?;
    let letter_images = normalize_letter_images(raw_letters, ts)?;

    Ok(NormalizedBackupData {
        modules,
        sets,
        states,
        rels,
        formulas,
        letter_images,
    })
}

fn normalize_modules(
    raw_modules: &[Value],
    ts: &str,
) -> Result<Vec<(i64, ModuleRecord)>, StorageError> {
    let objects = collect_objects(raw_modules, "模块")?;
    let mut allocator = IdAllocator::from_objects(&objects);
    let mut out = Vec::with_capacity(objects.len());

    for (idx, obj) in objects.into_iter().enumerate() {
        let id = allocator.assign(obj.get("id"), idx);
        let name = non_empty_string_or(obj.get("name"), || format!("模块 {}", idx + 1));
        let desc = opt_string(obj.get("desc")).unwrap_or_default();
        let entity_type = normalize_entity_type(obj.get("type"));
        let sort = opt_i64(obj.get("sort")).unwrap_or(i64::try_from(idx).unwrap_or(i64::MAX));
        let cube_mode = normalize_cube_mode(field(obj, "cubeMode", "cube_mode"));
        let color = normalize_hex_color(obj.get("color"));
        let folder = opt_string(obj.get("folder"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let icon_svg = opt_string(field(obj, "iconSvg", "icon_svg"))
            .and_then(|raw| sanitize_optional_svg(Some(&raw)));
        let create_time = opt_non_empty_string(field(obj, "createTime", "create_time"))
            .unwrap_or_else(|| ts.to_string());

        out.push((
            id,
            ModuleRecord {
                id: Some(id),
                name,
                desc,
                entity_type,
                sort,
                cube_mode,
                color,
                folder,
                icon_svg,
                create_time,
            },
        ));
    }

    Ok(out)
}

fn normalize_sets(
    raw_sets: &[Value],
    valid_module_ids: &HashSet<i64>,
    ts: &str,
) -> Result<Vec<(i64, SetRecord)>, StorageError> {
    let objects = collect_objects(raw_sets, "状态集")?;
    let mut allocator = IdAllocator::from_objects(&objects);
    let mut seen_names: HashSet<(i64, String)> = HashSet::new();
    let mut out = Vec::with_capacity(objects.len());

    for (idx, obj) in objects.into_iter().enumerate() {
        let Some(module_id) = opt_i64(field(obj, "moduleId", "module_id")) else {
            continue;
        };
        if !valid_module_ids.contains(&module_id) {
            continue;
        }
        let name = non_empty_string_or(obj.get("name"), || format!("状态集 {}", idx + 1));
        if !seen_names.insert((module_id, name.clone())) {
            continue;
        }

        let id = allocator.assign(obj.get("id"), idx);
        let desc = opt_string(obj.get("desc")).unwrap_or_default();
        let entity_type = normalize_entity_type(obj.get("type"));
        let sort = opt_i64(obj.get("sort")).unwrap_or(i64::try_from(idx).unwrap_or(i64::MAX));
        let cube_mode = normalize_cube_mode(field(obj, "cubeMode", "cube_mode"));
        let create_time = opt_non_empty_string(field(obj, "createTime", "create_time"))
            .unwrap_or_else(|| ts.to_string());

        out.push((
            id,
            SetRecord {
                id: Some(id),
                module_id,
                name,
                desc,
                entity_type,
                sort,
                cube_mode,
                create_time,
            },
        ));
    }

    Ok(out)
}

fn normalize_states(
    raw_states: &[Value],
    ts: &str,
) -> Result<Vec<(i64, StateRecord)>, StorageError> {
    let objects = collect_objects(raw_states, "状态")?;
    let mut allocator = IdAllocator::from_objects(&objects);
    let mut out = Vec::with_capacity(objects.len());

    for (idx, obj) in objects.into_iter().enumerate() {
        let id = allocator.assign(obj.get("id"), idx);
        let name = non_empty_string_or(obj.get("name"), || format!("状态 {}", idx + 1));
        let code = opt_non_empty_string(obj.get("code")).unwrap_or_else(|| name.clone());
        let desc = opt_string(obj.get("desc")).unwrap_or_default();
        let raw_image = opt_string(obj.get("image")).unwrap_or_default();
        let raw_image_type = opt_string(field(obj, "imageType", "image_type")).unwrap_or_default();
        let (image, image_type) = sanitize_image_payload(&raw_image, &raw_image_type);
        let cube_mode = normalize_cube_mode(field(obj, "cubeMode", "cube_mode"));
        let preset_key = opt_non_empty_string(field(obj, "presetKey", "preset_key"));
        let create_time = opt_non_empty_string(field(obj, "createTime", "create_time"))
            .unwrap_or_else(|| ts.to_string());

        out.push((
            id,
            StateRecord {
                id: Some(id),
                code,
                name,
                desc,
                image,
                image_type,
                cube_mode,
                preset_key,
                create_time,
            },
        ));
    }

    Ok(out)
}

fn normalize_rels(
    raw_rels: &[Value],
    valid_state_ids: &HashSet<i64>,
    valid_set_ids: &HashSet<i64>,
) -> Result<Vec<(i64, StateSetRelRecord)>, StorageError> {
    let objects = collect_objects(raw_rels, "状态关联")?;
    let mut allocator = IdAllocator::from_objects(&objects);
    let mut seen_pairs: HashSet<(i64, i64)> = HashSet::new();
    let mut out = Vec::with_capacity(objects.len());

    for (idx, obj) in objects.into_iter().enumerate() {
        let Some(state_id) = opt_i64(field(obj, "stateId", "state_id")) else {
            continue;
        };
        let Some(set_id) = opt_i64(field(obj, "setId", "set_id")) else {
            continue;
        };
        if !valid_state_ids.contains(&state_id) || !valid_set_ids.contains(&set_id) {
            continue;
        }
        if !seen_pairs.insert((set_id, state_id)) {
            continue;
        }

        let id = allocator.assign(obj.get("id"), idx);
        let sort = opt_i64(obj.get("sort")).unwrap_or(i64::try_from(idx).unwrap_or(i64::MAX));
        let cube_mode = normalize_cube_mode(field(obj, "cubeMode", "cube_mode"));

        out.push((
            id,
            StateSetRelRecord {
                id: Some(id),
                state_id,
                set_id,
                sort,
                cube_mode,
            },
        ));
    }

    Ok(out)
}

fn normalize_formulas(
    raw_formulas: &[Value],
    valid_state_ids: &HashSet<i64>,
    ts: &str,
) -> Result<Vec<(i64, FormulaRecord)>, StorageError> {
    let objects = collect_objects(raw_formulas, "公式")?;
    let mut allocator = IdAllocator::from_objects(&objects);
    let mut out = Vec::with_capacity(objects.len());

    for (idx, obj) in objects.into_iter().enumerate() {
        let Some(state_id) = opt_i64(field(obj, "stateId", "state_id")) else {
            continue;
        };
        if !valid_state_ids.contains(&state_id) {
            continue;
        }
        let Some(content) = opt_non_empty_string(obj.get("content")) else {
            continue;
        };

        let id = allocator.assign(obj.get("id"), idx);
        let cube_mode = normalize_cube_mode(field(obj, "cubeMode", "cube_mode"));
        let formatted = opt_non_empty_string(obj.get("formatted"))
            .unwrap_or_else(|| format_formula(&content, cube_mode));
        let hand = opt_string(obj.get("hand"))
            .map(|raw| normalize_grip_hand(&raw))
            .unwrap_or(GripHand::None);
        let remark = opt_string(obj.get("remark")).unwrap_or_default();
        let mastered = parse_bool(obj.get("mastered"));
        let is_scramble = parse_bool(field(obj, "isScramble", "is_scramble"));
        let sort = opt_i64(obj.get("sort")).unwrap_or(i64::try_from(idx).unwrap_or(i64::MAX));
        let create_time = opt_non_empty_string(field(obj, "createTime", "create_time"))
            .unwrap_or_else(|| ts.to_string());

        out.push((
            id,
            FormulaRecord {
                id: Some(id),
                state_id,
                content,
                formatted,
                hand,
                remark,
                mastered,
                is_scramble,
                sort,
                cube_mode,
                create_time,
            },
        ));
    }

    Ok(out)
}

fn normalize_letter_images(
    raw_letters: &[Value],
    ts: &str,
) -> Result<Vec<LetterImageRecord>, StorageError> {
    let objects = collect_objects(raw_letters, "字母图例")?;
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<LetterImageRecord> = Vec::with_capacity(objects.len());

    for obj in objects {
        let raw_image = opt_string(obj.get("image")).unwrap_or_default();
        let raw_image_type = opt_string(field(obj, "imageType", "image_type")).unwrap_or_default();
        let (image, image_type) = sanitize_image_payload(&raw_image, &raw_image_type);
        if image.is_empty() || image_type == ImageType::Empty {
            continue;
        }

        let raw_key = opt_string(obj.get("key"))
            .or_else(|| opt_string(obj.get("letter")))
            .unwrap_or_default();
        let trimmed_key = raw_key.trim();
        let (mode, letter) = if let Some((prefix_mode, rest)) = split_mode_prefix(trimmed_key) {
            (prefix_mode, rest.trim().to_string())
        } else {
            let mode = normalize_cube_mode(obj.get("mode"));
            let letter =
                opt_non_empty_string(obj.get("letter")).unwrap_or_else(|| trimmed_key.to_string());
            (mode, letter)
        };
        if letter.is_empty() {
            continue;
        }

        let key = format!("{}_{}", mode.as_str(), letter);
        let update_time = opt_non_empty_string(field(obj, "updateTime", "update_time"))
            .unwrap_or_else(|| ts.to_string());
        let record = LetterImageRecord {
            key: key.clone(),
            mode,
            letter,
            image,
            image_type,
            update_time,
        };

        if let Some(&existing_idx) = by_key.get(&key) {
            out[existing_idx] = record;
        } else {
            by_key.insert(key, out.len());
            out.push(record);
        }
    }

    Ok(out)
}

fn replace_domain_tables_tx(
    tx: &Transaction<'_>,
    data: &NormalizedBackupData,
) -> Result<(), StorageError> {
    tx.execute_batch(
        "DELETE FROM letter_images;
         DELETE FROM formulas;
         DELETE FROM state_set_rel;
         DELETE FROM states;
         DELETE FROM sets;
         DELETE FROM modules;
         DELETE FROM states_fts;",
    )?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO modules (id, name, desc, type, sort, cube_mode, color, folder, icon_svg, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for (id, m) in &data.modules {
            stmt.execute(params![
                id,
                m.name,
                m.desc,
                m.entity_type.as_str(),
                m.sort,
                m.cube_mode.as_str(),
                m.color,
                m.folder,
                m.icon_svg,
                m.create_time,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO sets (id, module_id, name, desc, type, sort, cube_mode, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for (id, s) in &data.sets {
            stmt.execute(params![
                id,
                s.module_id,
                s.name,
                s.desc,
                s.entity_type.as_str(),
                s.sort,
                s.cube_mode.as_str(),
                s.create_time,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO states (id, code, name, desc, image, image_type, cube_mode, preset_key, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for (id, st) in &data.states {
            stmt.execute(params![
                id,
                st.code,
                st.name,
                st.desc,
                st.image,
                st.image_type.as_str(),
                st.cube_mode.as_str(),
                st.preset_key,
                st.create_time,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO state_set_rel (id, state_id, set_id, sort, cube_mode)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (id, r) in &data.rels {
            stmt.execute(params![
                id,
                r.state_id,
                r.set_id,
                r.sort,
                r.cube_mode.as_str(),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO formulas (id, state_id, content, formatted, hand, remark, mastered, is_scramble, sort, cube_mode, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (id, f) in &data.formulas {
            stmt.execute(params![
                id,
                f.state_id,
                f.content,
                f.formatted,
                f.hand.as_str(),
                f.remark,
                i64::from(f.mastered),
                i64::from(f.is_scramble),
                f.sort,
                f.cube_mode.as_str(),
                f.create_time,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO letter_images (key, mode, letter, image, image_type, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for li in &data.letter_images {
            stmt.execute(params![
                li.key,
                li.mode.as_str(),
                li.letter,
                li.image,
                li.image_type.as_str(),
                li.update_time,
            ])?;
        }
    }

    Ok(())
}

struct IdAllocator {
    reserved: HashSet<i64>,
    used: HashSet<i64>,
    next_fallback: i64,
}

impl IdAllocator {
    fn from_objects(objects: &[&Map<String, Value>]) -> Self {
        let mut reserved = HashSet::new();
        for obj in objects {
            if let Some(id) = opt_i64(obj.get("id")).filter(|&id| id > 0) {
                reserved.insert(id);
            }
        }
        Self {
            reserved,
            used: HashSet::new(),
            next_fallback: 1,
        }
    }

    fn assign(&mut self, raw_id: Option<&Value>, idx: usize) -> i64 {
        if let Some(explicit) = opt_i64(raw_id).filter(|&id| id > 0) {
            if self.used.insert(explicit) {
                return explicit;
            }
        }
        let preferred = i64::try_from(idx).unwrap_or(0).saturating_add(1);
        if preferred > 0 && !self.reserved.contains(&preferred) && self.used.insert(preferred) {
            return preferred;
        }
        while self.reserved.contains(&self.next_fallback) || self.used.contains(&self.next_fallback)
        {
            self.next_fallback = self.next_fallback.saturating_add(1);
        }
        let id = self.next_fallback;
        self.used.insert(id);
        self.next_fallback = self.next_fallback.saturating_add(1);
        id
    }
}

fn collect_objects<'a>(
    raw: &'a [Value],
    kind: &str,
) -> Result<Vec<&'a Map<String, Value>>, StorageError> {
    let mut objects = Vec::with_capacity(raw.len());
    for val in raw {
        let Some(obj) = val.as_object() else {
            return Err(StorageError::InvalidInput(format!(
                "备份中的{kind}记录格式无效"
            )));
        };
        objects.push(obj);
    }
    Ok(objects)
}

fn field<'a>(obj: &'a Map<String, Value>, camel: &str, snake: &str) -> Option<&'a Value> {
    obj.get(camel).or_else(|| obj.get(snake))
}

fn array_field<'a>(obj: &'a Map<String, Value>, camel: &str, snake: &str) -> &'a [Value] {
    field(obj, camel, snake)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn opt_string(val: Option<&Value>) -> Option<String> {
    match val {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn opt_non_empty_string(val: Option<&Value>) -> Option<String> {
    let s = opt_string(val)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn non_empty_string_or<F>(val: Option<&Value>, fallback: F) -> String
where
    F: FnOnce() -> String,
{
    opt_non_empty_string(val).unwrap_or_else(fallback)
}

fn opt_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    if let Some(u) = v.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
            return Some(f as i64);
        }
    }
    None
}

fn parse_bool(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => {
            n.as_i64().is_some_and(|i| i != 0) || n.as_f64().is_some_and(|f| f != 0.0)
        }
        Some(Value::String(s)) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1")
        }
        _ => false,
    }
}

fn normalize_cube_mode(val: Option<&Value>) -> CubeMode {
    match val.and_then(Value::as_str).map(str::trim) {
        Some("2x2") => CubeMode::Cube2x2,
        Some("3x3") => CubeMode::Cube3x3,
        Some("4x4") => CubeMode::Cube4x4,
        _ => CubeMode::Cube3x3,
    }
}

fn normalize_grip_hand(raw: &str) -> GripHand {
    let trimmed = raw.trim();
    match GripHand::from_legacy_str(trimmed) {
        GripHand::None => GripHand::from_legacy_str(&trimmed.to_ascii_lowercase()),
        matched => matched,
    }
}

fn normalize_entity_type(val: Option<&Value>) -> EntityType {
    if val.and_then(Value::as_str).map(str::trim) == Some("builtIn") {
        EntityType::BuiltIn
    } else {
        EntityType::Custom
    }
}

fn normalize_hex_color(val: Option<&Value>) -> String {
    if let Some(raw) = val.and_then(Value::as_str) {
        let trimmed = raw.trim();
        if trimmed.starts_with('#')
            && matches!(trimmed.len(), 4 | 5 | 7 | 9)
            && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return trimmed.to_string();
        }
    }
    "#2563EB".to_string()
}

fn split_mode_prefix(raw: &str) -> Option<(CubeMode, &str)> {
    for mode in CubeMode::ALL {
        let prefix = format!("{}_", mode.as_str());
        if let Some(rest) = raw.strip_prefix(&prefix) {
            return Some((mode, rest));
        }
    }
    None
}
