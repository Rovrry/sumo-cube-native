use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sumo_core::domain::{
    BackupRecord, CubeMode, EntityType, FormulaRecord, GripHand, ImageType, LetterImageRecord,
    ModuleRecord, SetRecord, SolvePenalty, SolveRecord, SolveSource, StateRecord,
};
use sumo_storage::{escape_fts5_query, ModuleProgress, Storage, StorageError};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempDbDir {
    path: PathBuf,
}

impl TempDbDir {
    fn new(prefix: &str) -> std::io::Result<Self> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sumo-storage-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self { path: dir })
    }

    fn db_path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDbDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sample_module(name: &str, entity_type: EntityType, mode: CubeMode, sort: i64) -> ModuleRecord {
    ModuleRecord {
        id: None,
        name: name.to_string(),
        desc: format!("{name} desc"),
        entity_type,
        sort,
        cube_mode: mode,
        color: "#0EA5E9".to_string(),
        folder: None,
        icon_svg: None,
        create_time: String::new(),
    }
}

fn sample_set(
    module_id: i64,
    name: &str,
    entity_type: EntityType,
    mode: CubeMode,
    sort: i64,
) -> SetRecord {
    SetRecord {
        id: None,
        module_id,
        name: name.to_string(),
        desc: format!("{name} desc"),
        entity_type,
        sort,
        cube_mode: mode,
        create_time: String::new(),
    }
}

fn sample_state(code: &str, name: &str, desc: &str, mode: CubeMode) -> StateRecord {
    StateRecord {
        id: None,
        code: code.to_string(),
        name: name.to_string(),
        desc: desc.to_string(),
        image: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="20" height="20"/></svg>"#.to_string(),
        image_type: ImageType::Svg,
        cube_mode: mode,
        preset_key: None,
        create_time: String::new(),
    }
}

fn sample_formula(
    state_id: i64,
    content: &str,
    mode: CubeMode,
    mastered: bool,
    is_scramble: bool,
) -> FormulaRecord {
    FormulaRecord {
        id: None,
        state_id,
        content: content.to_string(),
        formatted: String::new(),
        hand: GripHand::Middle,
        remark: String::new(),
        mastered,
        is_scramble,
        sort: 0,
        cube_mode: mode,
        create_time: String::new(),
    }
}

#[test]
fn test_pragmas_applied_on_file_db() {
    let dir = TempDbDir::new("pragmas").expect("create temp dir");
    let db_path = dir.db_path("sumo.db");

    let mut storage = Storage::open(&db_path).expect("open file storage");
    let pragmas = storage.pragma_status().expect("query pragmas");

    assert_eq!(pragmas.journal_mode.to_ascii_lowercase(), "wal");
    assert_eq!(pragmas.foreign_keys, 1);
    assert_eq!(pragmas.synchronous, 1);
    assert_eq!(pragmas.cache_size, -2000);

    // Confirm foreign keys are actively enforced (reject orphan set).
    let orphan_set = sample_set(999_999, "orphan", EntityType::Custom, CubeMode::Cube3x3, 0);
    assert!(storage.add_set(&orphan_set).is_err());

    // Confirm in-memory storage also applies foreign keys and cache size.
    let mem = Storage::open_in_memory().expect("open in-memory storage");
    let mem_pragmas = mem.pragma_status().expect("query in-memory pragmas");
    assert_eq!(mem_pragmas.foreign_keys, 1);
    assert_eq!(mem_pragmas.cache_size, -2000);

    // Reopening the same file DB must be idempotent and retain data.
    let mod_id = storage
        .add_module(&sample_module(
            "LBL",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("insert module before reopen");
    drop(storage);

    let reopened = Storage::open(&db_path).expect("reopen file storage");
    let mods = reopened
        .list_modules(CubeMode::Cube3x3)
        .expect("list modules after reopen");
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0].id, Some(mod_id));
}

#[test]
fn test_mastery_rollup_ignores_scramble_formulas() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_id = storage
        .add_module(&sample_module(
            "CFOP-F2L",
            EntityType::Custom,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add module");
    let all_set_id = storage
        .add_set(&sample_set(
            mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add all set");
    let state_id = storage
        .add_state(
            &sample_state("F2L-01", "基本槽位", "右手标态", CubeMode::Cube3x3),
            &[all_set_id],
        )
        .expect("add state");

    // Only a scramble formula marked mastered=true -> state is NOT mastered.
    storage
        .add_formula(&sample_formula(
            state_id,
            "R U' R'",
            CubeMode::Cube3x3,
            true,
            true,
        ))
        .expect("add scramble formula");

    assert!(!storage
        .is_state_mastered(state_id)
        .expect("check state mastered"));
    assert_eq!(
        storage.module_progress(mod_id).expect("module progress"),
        ModuleProgress {
            mastered: 0,
            total: 1,
            percent: 0
        }
    );

    // Add a non-scramble formula with mastered=false -> still false.
    let alg_id = storage
        .add_formula(&sample_formula(
            state_id,
            "U R U' R'",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add algorithm formula");
    assert!(!storage
        .is_state_mastered(state_id)
        .expect("check state mastered"));

    // Toggle non-scramble formula to mastered=true -> state becomes mastered.
    let toggled_on = storage
        .toggle_formula_mastered(alg_id)
        .expect("toggle mastered on");
    assert!(toggled_on);
    assert!(storage
        .is_state_mastered(state_id)
        .expect("state should now be mastered"));
    assert_eq!(
        storage.module_progress(mod_id).expect("module progress"),
        ModuleProgress {
            mastered: 1,
            total: 1,
            percent: 100
        }
    );

    // Toggle off again -> back to false.
    let toggled_off = storage
        .toggle_formula_mastered(alg_id)
        .expect("toggle mastered off");
    assert!(!toggled_off);
    assert!(!storage
        .is_state_mastered(state_id)
        .expect("state should be unmastered"));
}

#[test]
fn test_remove_from_set_vs_permanent_delete() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_id = storage
        .add_module(&sample_module(
            "F2L",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add module");
    let all_set_id = storage
        .add_set(&sample_set(
            mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add builtIn all set");
    let custom_set_id = storage
        .add_set(&sample_set(
            mod_id,
            "易错练习集",
            EntityType::Custom,
            CubeMode::Cube3x3,
            1,
        ))
        .expect("add custom set");

    let state_id = storage
        .add_state(
            &sample_state("F2L-05", "顶层同色", "自定义练习", CubeMode::Cube3x3),
            &[all_set_id, custom_set_id],
        )
        .expect("add shared state");

    storage
        .add_formula(&sample_formula(
            state_id,
            "R U R' U'",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add formula");

    assert_eq!(
        storage
            .list_states_in_set(all_set_id)
            .expect("list all set")
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_states_in_set(custom_set_id)
            .expect("list custom set")
            .len(),
        1
    );

    // Removing from custom set only deletes that set's relation.
    storage
        .remove_state_from_set(state_id, custom_set_id)
        .expect("remove from custom set");
    assert!(storage
        .list_states_in_set(custom_set_id)
        .expect("custom set now empty")
        .is_empty());
    assert_eq!(
        storage
            .list_states_in_set(all_set_id)
            .expect("all set still retains state")
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_formulas_for_state(state_id)
            .expect("formulas remain intact")
            .len(),
        1
    );

    // Built-in "全部状态" set cannot be removed from or deleted.
    assert!(matches!(
        storage.remove_state_from_set(state_id, all_set_id),
        Err(StorageError::Forbidden(_))
    ));
    assert!(matches!(
        storage.delete_set(all_set_id),
        Err(StorageError::Forbidden(_))
    ));

    // Permanent delete removes state, relations, formulas, and FTS entry.
    storage
        .delete_state_permanently(state_id)
        .expect("delete state permanently");
    assert!(storage
        .list_states_in_set(all_set_id)
        .expect("all set now empty")
        .is_empty());
    assert!(storage
        .list_formulas_for_state(state_id)
        .expect("formulas cascaded")
        .is_empty());
    assert!(storage.get_state(state_id).expect("get state").is_none());
    assert!(storage
        .search_states_fts(None, "F2L-05", 10)
        .expect("search after delete")
        .is_empty());
}

#[test]
fn test_fts5_search_handles_cube_notation_chinese_and_unbalanced_quotes() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_id = storage
        .add_module(&sample_module(
            "F2L",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add module");
    let all_set_id = storage
        .add_set(&sample_set(
            mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add set");

    let target_id = storage
        .add_state(
            &sample_state("F2L-01", "层先十字", "基础入门态", CubeMode::Cube3x3),
            &[all_set_id],
        )
        .expect("add target state");
    storage
        .add_formula(&sample_formula(
            target_id,
            "R' U2 R",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add formula with prime");

    // Distractor state without prime on R to verify punctuation-aware matching.
    let distractor_id = storage
        .add_state(
            &sample_state("F2L-02", "两面还原", "对照状态", CubeMode::Cube3x3),
            &[all_set_id],
        )
        .expect("add distractor state");
    storage
        .add_formula(&sample_formula(
            distractor_id,
            "R U2 R",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add formula without prime");

    // 1. Cube notation with prime apostrophe
    let hits_moves = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "R' U2", 10)
        .expect("search R' U2 should succeed");
    assert_eq!(hits_moves.len(), 1);
    assert_eq!(hits_moves[0].state_id, target_id);
    assert_eq!(hits_moves[0].code, "F2L-01");

    // 2. Hyphenated state code
    let hits_code = storage
        .search_states_fts(None, "F2L-01", 10)
        .expect("search F2L-01 should succeed");
    assert_eq!(hits_code.len(), 1);
    assert_eq!(hits_code[0].state_id, target_id);

    // 3. 2-char Chinese prefix and non-prefix CJK substring
    let hits_cn_prefix = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "层先", 10)
        .expect("search 层先 should succeed");
    assert_eq!(hits_cn_prefix.len(), 1);
    assert_eq!(hits_cn_prefix[0].state_id, target_id);

    let hits_cn_sub = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "十字", 10)
        .expect("search 十字 should succeed");
    assert_eq!(hits_cn_sub.len(), 1);
    assert_eq!(hits_cn_sub[0].state_id, target_id);

    // 4. Unbalanced quotes and FTS5 boolean/wildcard operators must never fail
    let hits_unclosed = storage
        .search_states_fts(None, "\"unclosed", 10)
        .expect("search unbalanced quote must not error");
    assert!(hits_unclosed.is_empty());

    let hits_operators = storage
        .search_states_fts(None, "OR NOT *", 10)
        .expect("search FTS5 operators must not error");
    assert!(hits_operators.is_empty());

    for raw in [
        "\"unclosed",
        "OR NOT *",
        "AND OR NEAR : ^ - ( ) *",
        "\"\"\"",
        "foo\0bar",
    ] {
        let escaped = escape_fts5_query(raw);
        assert!(!escaped.is_empty());
        assert!(storage.search_states_fts(None, raw, 10).is_ok());
    }

    // Mode filter isolates 2x2 from 3x3 hits
    assert!(storage
        .search_states_fts(Some(CubeMode::Cube2x2), "F2L-01", 10)
        .expect("mode filtered search")
        .is_empty());

    // LIKE metacharacters in CJK supplement must be escaped literally (never act as wildcards)
    assert!(storage
        .search_states_fts(Some(CubeMode::Cube3x3), "十字%", 10)
        .expect("escaped CJK percent query")
        .is_empty());
    assert!(storage
        .search_states_fts(Some(CubeMode::Cube3x3), "%十字", 10)
        .expect("escaped CJK leading percent query")
        .is_empty());
}

#[test]
fn test_fts5_apostrophe_search_does_not_truncate_beyond_limit_with_many_distractors() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_id = storage
        .add_module(&sample_module(
            "OLL",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add module");
    let all_set_id = storage
        .add_set(&sample_set(
            mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add set");

    // Insert 50 distractors containing "R U2" (without apostrophe) ahead of the true target.
    for i in 1..=50 {
        let code = format!("DIST-{i:02}");
        let distractor_id = storage
            .add_state(
                &sample_state(
                    &code,
                    &format!("普通十字{i:02}"),
                    "干扰状态",
                    CubeMode::Cube3x3,
                ),
                &[all_set_id],
            )
            .expect("add distractor state");
        storage
            .add_formula(&sample_formula(
                distractor_id,
                "R U2 R U2",
                CubeMode::Cube3x3,
                false,
                false,
            ))
            .expect("add distractor formula");
    }

    // Insert the single state actually containing "R' U2" after all 50 distractors.
    let target_id = storage
        .add_state(
            &sample_state("TARGET-51", "目标十字", "含撇号目标态", CubeMode::Cube3x3),
            &[all_set_id],
        )
        .expect("add target state");
    storage
        .add_formula(&sample_formula(
            target_id,
            "R' U2 R",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add target formula");

    // Both pure FTS5 ("R' U2") and mixed CJK+apostrophe ("十字 R' U2") with small limit=5 must recall target.
    let hits = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "R' U2", 5)
        .expect("search R' U2 with 50 distractors");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].state_id, target_id);
    assert_eq!(hits[0].code, "TARGET-51");

    let cjk_hits = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "十字 R' U2", 5)
        .expect("search 十字 R' U2 with 50 distractors");
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].state_id, target_id);
}

#[test]
fn test_module_set_update_delete_and_fts_sync() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let builtin_mod_id = storage
        .add_module(&sample_module(
            "OLL",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add built-in module");
    let custom_mod_id = storage
        .add_module(&sample_module(
            "我的模块",
            EntityType::Custom,
            CubeMode::Cube3x3,
            1,
        ))
        .expect("add custom module");

    assert_eq!(
        storage
            .list_modules(CubeMode::Cube3x3)
            .expect("list modules")
            .len(),
        2
    );
    assert!(matches!(
        storage.delete_module(builtin_mod_id),
        Err(StorageError::Forbidden(_))
    ));

    let mut updated_mod = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list")
        .into_iter()
        .find(|m| m.id == Some(custom_mod_id))
        .expect("find custom module");
    updated_mod.name = "自定义进阶".to_string();
    storage.update_module(&updated_mod).expect("update module");

    let custom_all_set = storage
        .add_set(&sample_set(
            custom_mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add custom module all set");
    let extra_set = storage
        .add_set(&sample_set(
            custom_mod_id,
            "分组A",
            EntityType::Custom,
            CubeMode::Cube3x3,
            1,
        ))
        .expect("add extra set");
    assert_eq!(
        storage.list_sets(custom_mod_id).expect("list sets").len(),
        2
    );

    let state_id = storage
        .add_state(
            &sample_state("CUS-01", "初始名称", "初始描述", CubeMode::Cube3x3),
            &[custom_all_set, extra_set],
        )
        .expect("add state");
    let formula_id = storage
        .add_formula(&sample_formula(
            state_id,
            "R U R'",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add formula");

    // Update state and verify FTS reflects new name and drops old name.
    let mut state = storage
        .get_state(state_id)
        .expect("get state")
        .expect("state exists");
    state.name = "更新后状态名".to_string();
    storage.update_state(&state).expect("update state");
    assert!(storage
        .search_states_fts(None, "初始名称", 10)
        .expect("search old name")
        .is_empty());
    assert_eq!(
        storage
            .search_states_fts(None, "更新后状态名", 10)
            .expect("search new name")
            .len(),
        1
    );

    // Update formula and verify FTS reflects new formula.
    let mut f = storage
        .list_formulas_for_state(state_id)
        .expect("list formulas")
        .into_iter()
        .find(|x| x.id == Some(formula_id))
        .expect("formula exists");
    f.content = "M2 U M2 U2 M2 U M2".to_string();
    f.formatted = String::new();
    storage.update_formula(&f).expect("update formula");
    assert_eq!(
        storage
            .search_states_fts(None, "M2", 10)
            .expect("search updated formula")
            .len(),
        1
    );

    // Deleting custom set keeps state in custom_all_set; re-linking works cleanly.
    storage.delete_set(extra_set).expect("delete custom set");
    assert_eq!(
        storage
            .list_states_in_set(custom_all_set)
            .expect("state still in all set")
            .len(),
        1
    );
    let mut set_b = sample_set(
        custom_mod_id,
        "分组B",
        EntityType::Custom,
        CubeMode::Cube3x3,
        2,
    );
    let set_b_id = storage.add_set(&set_b).expect("add set B");
    set_b.id = Some(set_b_id);
    set_b.name = "分组B-重命名".to_string();
    storage.update_set(&set_b).expect("update set B");
    storage
        .add_state_to_set(state_id, set_b_id)
        .expect("link state to set B");
    assert_eq!(
        storage
            .list_sets_for_state(state_id)
            .expect("list sets for state")
            .len(),
        2
    );

    // Deleting formula updates FTS so removed move is no longer matched.
    storage.delete_formula(formula_id).expect("delete formula");
    assert!(storage
        .search_states_fts(None, "M2", 10)
        .expect("search deleted formula")
        .is_empty());

    // Deleting custom module cascades sets, relations, states, formulas, and FTS.
    storage
        .delete_module(custom_mod_id)
        .expect("delete custom module");
    assert!(storage.get_state(state_id).expect("get state").is_none());
    assert!(storage
        .search_states_fts(None, "更新后状态名", 10)
        .expect("fts cleared after module delete")
        .is_empty());
}

#[test]
fn test_letter_images_solves_settings_and_backups() {
    let mut storage = Storage::open_in_memory().expect("open memory db");

    // Letter images: reject ImageType::Empty
    let empty_img = LetterImageRecord {
        key: "3x3_R".to_string(),
        mode: CubeMode::Cube3x3,
        letter: "R".to_string(),
        image: "<svg/>".to_string(),
        image_type: ImageType::Empty,
        update_time: String::new(),
    };
    assert!(matches!(
        storage.upsert_letter_image(&empty_img),
        Err(StorageError::InvalidInput(_))
    ));

    // Letter images: reject dangerous non-image data URI
    let bad_img = LetterImageRecord {
        key: "3x3_U".to_string(),
        mode: CubeMode::Cube3x3,
        letter: "U".to_string(),
        image: "data:text/html;base64,PHNjcmlwdD4=".to_string(),
        image_type: ImageType::Png,
        update_time: String::new(),
    };
    assert!(matches!(
        storage.upsert_letter_image(&bad_img),
        Err(StorageError::InvalidInput(_))
    ));

    // Letter images: sanitize SVG and upsert
    let valid_img = LetterImageRecord {
        key: "3x3_R".to_string(),
        mode: CubeMode::Cube3x3,
        letter: "R".to_string(),
        image: r#"<svg onload="alert(1)" viewBox="0 0 16 16"><script>bad()</script><path d="M0 0h10"/></svg>"#.to_string(),
        image_type: ImageType::Svg,
        update_time: String::new(),
    };
    storage
        .upsert_letter_image(&valid_img)
        .expect("upsert letter image");
    let listed_imgs = storage
        .list_letter_images(Some(CubeMode::Cube3x3))
        .expect("list letter images");
    assert_eq!(listed_imgs.len(), 1);
    assert!(!listed_imgs[0].image.contains("<script"));
    assert!(!listed_imgs[0].image.contains("onload"));

    storage
        .delete_letter_image("3x3_R")
        .expect("delete letter image");
    assert!(storage
        .list_letter_images(None)
        .expect("list all letter images")
        .is_empty());

    // Timer solves
    let s1 = storage
        .add_timer_solve(&SolveRecord {
            id: None,
            cube_mode: CubeMode::Cube3x3,
            time_ms: 10_520,
            penalty: SolvePenalty::Ok,
            scramble: "R U R' U'".to_string(),
            solution: None,
            source: Some(SolveSource::Manual),
            created_at: "2026-12-12T10:00:00Z".to_string(),
        })
        .expect("add solve 1");
    let s2 = storage
        .add_timer_solve(&SolveRecord {
            id: None,
            cube_mode: CubeMode::Cube3x3,
            time_ms: 9_840,
            penalty: SolvePenalty::Plus2,
            scramble: "F R U R' U' F'".to_string(),
            solution: Some("R U R'".to_string()),
            source: Some(SolveSource::SmartCube),
            created_at: "2026-12-12T10:05:00Z".to_string(),
        })
        .expect("add solve 2");
    let solves = storage
        .list_timer_solves(CubeMode::Cube3x3)
        .expect("list solves");
    assert_eq!(solves.len(), 2);
    assert_eq!(solves[0].id, Some(s2));
    assert_eq!(solves[1].id, Some(s1));

    storage
        .update_timer_solve_penalty(s2, SolvePenalty::Dnf)
        .expect("update penalty to DNF");
    assert_eq!(
        storage
            .list_timer_solves(CubeMode::Cube3x3)
            .expect("list after penalty update")[0]
            .penalty,
        SolvePenalty::Dnf
    );

    storage.delete_timer_solve(s1).expect("delete solve 1");
    assert_eq!(
        storage
            .list_timer_solves(CubeMode::Cube3x3)
            .expect("list solves after delete")
            .len(),
        1
    );

    // Settings
    assert_eq!(
        storage.get_setting("locale").expect("get missing setting"),
        None
    );
    storage.set_setting("locale", "zh-CN").expect("set setting");
    storage
        .set_setting("locale", "en-US")
        .expect("overwrite setting");
    assert_eq!(
        storage.get_setting("locale").expect("get setting"),
        Some("en-US".to_string())
    );

    // Backups
    let b1 = storage
        .add_backup(&BackupRecord {
            id: None,
            name: "snapshot-1".to_string(),
            note: "before import".to_string(),
            data_json: "{}".to_string(),
            created_at: "2026-12-12T10:00:00Z".to_string(),
        })
        .expect("add backup");
    assert_eq!(storage.list_backups().expect("list backups").len(), 1);
    storage.delete_backup(b1).expect("delete backup");
    assert!(storage.list_backups().expect("list backups").is_empty());
}

#[test]
fn test_update_formula_recomputes_formatted_and_syncs_fts() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_id = storage
        .add_module(&sample_module(
            "OLL",
            EntityType::Custom,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add module");
    let set_id = storage
        .add_set(&sample_set(
            mod_id,
            "全部状态",
            EntityType::BuiltIn,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add set");
    let state_a = storage
        .add_state(
            &sample_state("OLL-A", "状态甲", "测试公式重算", CubeMode::Cube3x3),
            &[set_id],
        )
        .expect("add state A");
    let state_b = storage
        .add_state(
            &sample_state("OLL-B", "状态乙", "接收迁移公式", CubeMode::Cube3x3),
            &[set_id],
        )
        .expect("add state B");

    let formula_id = storage
        .add_formula(&sample_formula(
            state_a,
            "R U R'",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add formula");

    // 1. Editing content while leaving formatted equal to old_formatted recomputes formatted.
    let mut loaded = storage
        .list_formulas_for_state(state_a)
        .expect("list formulas")
        .into_iter()
        .find(|f| f.id == Some(formula_id))
        .expect("loaded formula");
    assert_eq!(loaded.formatted, "R U R'");

    loaded.content = "U2 F2".to_string();
    storage
        .update_formula(&loaded)
        .expect("update content with unchanged formatted");

    let after_recompute = storage
        .list_formulas_for_state(state_a)
        .expect("list after recompute")
        .into_iter()
        .find(|f| f.id == Some(formula_id))
        .expect("updated formula");
    assert_eq!(after_recompute.content, "U2 F2");
    assert_eq!(after_recompute.formatted, "U2 F2");
    assert_eq!(
        storage
            .search_states_fts(Some(CubeMode::Cube3x3), "F2", 10)
            .expect("fts search F2")
            .len(),
        1
    );
    assert!(storage
        .search_states_fts(Some(CubeMode::Cube3x3), "R'", 10)
        .expect("fts search old R'")
        .is_empty());

    // 2. Explicit custom formatted (differing from old_formatted) is normalized and preserved.
    let mut override_fmt = after_recompute;
    override_fmt.content = "R U2 R'".to_string();
    override_fmt.formatted = "R U2 R'2".to_string();
    storage
        .update_formula(&override_fmt)
        .expect("update with explicit formatted");

    let after_override = storage
        .list_formulas_for_state(state_a)
        .expect("list after override")
        .into_iter()
        .find(|f| f.id == Some(formula_id))
        .expect("formula after override");
    assert_eq!(after_override.content, "R U2 R'");
    assert_eq!(after_override.formatted, "R U2 R2'");
    assert_eq!(
        storage
            .search_states_fts(Some(CubeMode::Cube3x3), "R2'", 10)
            .expect("fts search R2'")
            .len(),
        1
    );

    // 3. Clearing formatted recomputes from content, and reassigning state_id updates both FTS rows.
    let mut moved = after_override;
    moved.state_id = state_b;
    moved.content = "L D L'".to_string();
    moved.formatted = "   ".to_string();
    storage
        .update_formula(&moved)
        .expect("move formula to state_b");

    assert!(storage
        .list_formulas_for_state(state_a)
        .expect("state_a formulas empty")
        .is_empty());
    let b_formulas = storage
        .list_formulas_for_state(state_b)
        .expect("state_b formulas");
    assert_eq!(b_formulas.len(), 1);
    assert_eq!(b_formulas[0].formatted, "L D L'");
    assert!(storage
        .search_states_fts(Some(CubeMode::Cube3x3), "R2'", 10)
        .expect("old FTS term dropped")
        .is_empty());
    let hits = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "L'", 10)
        .expect("fts search moved formula");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].state_id, state_b);
}

#[test]
fn test_cube_mode_consistency_and_transactional_delete_guards() {
    let mut storage = Storage::open_in_memory().expect("open memory db");
    let mod_3x3 = storage
        .add_module(&sample_module(
            "3x3模块",
            EntityType::Custom,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add 3x3 module");
    let mod_2x2 = storage
        .add_module(&sample_module(
            "2x2模块",
            EntityType::Custom,
            CubeMode::Cube2x2,
            0,
        ))
        .expect("add 2x2 module");

    // add_set rejects mode mismatch against parent module.
    assert!(matches!(
        storage.add_set(&sample_set(
            mod_3x3,
            "错误二阶集",
            EntityType::Custom,
            CubeMode::Cube2x2,
            0,
        )),
        Err(StorageError::InvalidInput(_))
    ));

    let set_3x3 = storage
        .add_set(&sample_set(
            mod_3x3,
            "三阶集",
            EntityType::Custom,
            CubeMode::Cube3x3,
            0,
        ))
        .expect("add 3x3 set");
    let set_2x2 = storage
        .add_set(&sample_set(
            mod_2x2,
            "二阶集",
            EntityType::Custom,
            CubeMode::Cube2x2,
            0,
        ))
        .expect("add 2x2 set");

    // update_module forbids changing cube_mode while child sets exist.
    let mut mod_3x3_rec = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list 3x3 modules")
        .into_iter()
        .find(|m| m.id == Some(mod_3x3))
        .expect("find 3x3 module");
    mod_3x3_rec.cube_mode = CubeMode::Cube4x4;
    assert!(matches!(
        storage.update_module(&mod_3x3_rec),
        Err(StorageError::InvalidInput(_))
    ));

    // add_state rejects mismatched target set modes atomically (no partial state row created).
    assert!(matches!(
        storage.add_state(
            &sample_state("BAD-STATE", "错配状态", "不应插入", CubeMode::Cube3x3),
            &[set_3x3, set_2x2],
        ),
        Err(StorageError::InvalidInput(_))
    ));
    assert!(storage
        .search_states_fts(None, "BAD-STATE", 10)
        .expect("no leaked FTS row")
        .is_empty());

    let state_3x3 = storage
        .add_state(
            &sample_state("S-3", "三阶态", "正常三阶", CubeMode::Cube3x3),
            &[set_3x3],
        )
        .expect("add 3x3 state");
    let state_2x2 = storage
        .add_state(
            &sample_state("S-2", "二阶态", "正常二阶", CubeMode::Cube2x2),
            &[set_2x2],
        )
        .expect("add 2x2 state");

    // add_state_to_set rejects cross-mode link.
    assert!(matches!(
        storage.add_state_to_set(state_3x3, set_2x2),
        Err(StorageError::InvalidInput(_))
    ));

    // update_set rejects mode mismatch with parent module or changing mode with child relations.
    let mut set_3x3_rec = storage
        .list_sets(mod_3x3)
        .expect("list 3x3 sets")
        .into_iter()
        .find(|s| s.id == Some(set_3x3))
        .expect("find 3x3 set");
    set_3x3_rec.cube_mode = CubeMode::Cube2x2;
    assert!(matches!(
        storage.update_set(&set_3x3_rec),
        Err(StorageError::InvalidInput(_))
    ));
    set_3x3_rec.module_id = mod_2x2;
    assert!(matches!(
        storage.update_set(&set_3x3_rec),
        Err(StorageError::InvalidInput(_))
    ));

    // add_formula and update_formula enforce parent state's cube_mode.
    assert!(matches!(
        storage.add_formula(&sample_formula(
            state_3x3,
            "R U R'",
            CubeMode::Cube2x2,
            false,
            false,
        )),
        Err(StorageError::InvalidInput(_))
    ));
    let formula_id = storage
        .add_formula(&sample_formula(
            state_3x3,
            "R U R'",
            CubeMode::Cube3x3,
            false,
            false,
        ))
        .expect("add matching formula");
    let mut formula_rec = storage
        .list_formulas_for_state(state_3x3)
        .expect("list formulas")
        .into_iter()
        .find(|f| f.id == Some(formula_id))
        .expect("find formula");
    formula_rec.cube_mode = CubeMode::Cube2x2;
    assert!(matches!(
        storage.update_formula(&formula_rec),
        Err(StorageError::InvalidInput(_))
    ));
    formula_rec.cube_mode = CubeMode::Cube3x3;
    formula_rec.state_id = state_2x2;
    assert!(matches!(
        storage.update_formula(&formula_rec),
        Err(StorageError::InvalidInput(_))
    ));

    // update_state forbids changing cube_mode while child relations or formulas exist.
    let mut state_3x3_rec = storage
        .get_state(state_3x3)
        .expect("get state")
        .expect("state exists");
    state_3x3_rec.cube_mode = CubeMode::Cube4x4;
    assert!(matches!(
        storage.update_state(&state_3x3_rec),
        Err(StorageError::InvalidInput(_))
    ));

    // Removing the state from its only set leaves the formula -> still forbidden to change mode.
    storage
        .remove_state_from_set(state_3x3, set_3x3)
        .expect("remove from custom set");
    assert!(matches!(
        storage.update_state(&state_3x3_rec),
        Err(StorageError::InvalidInput(_))
    ));

    // Once both relations and formulas are cleared, changing empty state's cube_mode succeeds.
    storage.delete_formula(formula_id).expect("delete formula");
    storage
        .update_state(&state_3x3_rec)
        .expect("update unlinked empty state cube_mode");
    assert_eq!(
        storage
            .get_state(state_3x3)
            .expect("get updated state")
            .expect("exists")
            .cube_mode,
        CubeMode::Cube4x4
    );

    // Empty custom set can also change cube_mode (even when moving to a matching module) and delete cleanly.
    let mut empty_set_rec = storage
        .list_sets(mod_3x3)
        .expect("list 3x3 sets")
        .into_iter()
        .find(|s| s.id == Some(set_3x3))
        .expect("find empty set");
    empty_set_rec.module_id = mod_2x2;
    empty_set_rec.cube_mode = CubeMode::Cube2x2;
    storage
        .update_set(&empty_set_rec)
        .expect("retarget empty set to 2x2 module");
    storage
        .delete_set(set_3x3)
        .expect("delete empty custom set");

    // Now mod_3x3 has zero child sets, so changing its cube_mode succeeds.
    mod_3x3_rec.cube_mode = CubeMode::Cube4x4;
    storage
        .update_module(&mod_3x3_rec)
        .expect("update empty module cube_mode");
    assert_eq!(
        storage
            .list_modules(CubeMode::Cube4x4)
            .expect("list 4x4 modules")
            .len(),
        1
    );

    // Transactional guards report NotFound cleanly for nonexistent set IDs.
    assert!(matches!(
        storage.delete_set(999_999),
        Err(StorageError::NotFound { entity: "set", .. })
    ));
    assert!(matches!(
        storage.remove_state_from_set(state_2x2, 999_999),
        Err(StorageError::NotFound { entity: "set", .. })
    ));
}
