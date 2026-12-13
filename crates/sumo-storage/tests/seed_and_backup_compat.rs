use std::collections::HashSet;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sumo_core::domain::{
    CubeMode, EntityType, FormulaRecord, GripHand, ImageType, LetterImageRecord, ModuleRecord,
    SetRecord, SolvePenalty, SolveRecord, SolveSource, StateRecord,
};
use sumo_storage::{ImportReport, SeedReport, Storage, StorageError};

fn count_states_for_mode(storage: &Storage, mode: CubeMode) -> Result<usize, StorageError> {
    let modules = storage.list_modules(mode)?;
    let mut seen_ids = HashSet::new();
    for m in modules {
        let Some(mid) = m.id else {
            continue;
        };
        for set in storage.list_sets(mid)? {
            let Some(sid) = set.id else {
                continue;
            };
            for st in storage.list_states_in_set(sid)? {
                if let Some(state_id) = st.id {
                    seen_ids.insert(state_id);
                }
            }
        }
    }
    Ok(seen_ids.len())
}

#[test]
fn test_seed_all_modes_and_idempotent_preserves_user_mastery() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");

    let r2: SeedReport = storage.seed_mode(CubeMode::Cube2x2).expect("seed 2x2");
    let r3: SeedReport = storage.seed_mode(CubeMode::Cube3x3).expect("seed 3x3");
    let r4: SeedReport = storage.seed_mode(CubeMode::Cube4x4).expect("seed 4x4");

    assert_eq!(r2.added_states, 24);
    assert!(r2.version_updated);
    assert_eq!(r3.added_states, 302);
    assert!(r3.version_updated);
    assert_eq!(r4.added_states, 18);
    assert!(r4.version_updated);

    let count_2 = count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2");
    let count_3 = count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count 3x3");
    let count_4 = count_states_for_mode(&storage, CubeMode::Cube4x4).expect("count 4x4");

    assert_eq!(count_2, 24);
    assert_eq!(count_3, 302);
    assert_eq!(count_4, 18);
    assert_eq!(count_2 + count_3 + count_4, 344);

    // Version keys must be recorded in settings
    assert!(storage
        .get_setting("preset_version_2x2")
        .expect("get 2x2 version")
        .is_some());
    assert!(storage
        .get_setting("preset_version_3x3")
        .expect("get 3x3 version")
        .is_some());
    assert!(storage
        .get_setting("preset_version_4x4")
        .expect("get 4x4 version")
        .is_some());

    // FTS5 index must be immediately searchable across all 3 modes right after seeding
    let fts_hits_3x3 = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "层先", 10)
        .expect("fts search 3x3 after seeding");
    assert!(!fts_hits_3x3.is_empty());
    let fts_hits_2x2 = storage
        .search_states_fts(Some(CubeMode::Cube2x2), "Ortega", 10)
        .expect("fts search 2x2 after seeding");
    assert!(!fts_hits_2x2.is_empty());
    let fts_hits_4x4 = storage
        .search_states_fts(Some(CubeMode::Cube4x4), "Parity", 10)
        .expect("fts search 4x4 after seeding");
    assert!(!fts_hits_4x4.is_empty());
    let fts_hits_prime = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "R' U2", 10)
        .expect("fts search prime notation after seeding");
    assert!(!fts_hits_prime.is_empty());

    // Pick a 3x3 state, mark a non-scramble formula mastered=true, edit remark, and add a custom formula
    let mods_3 = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list 3x3 modules");
    let first_mod_id = mods_3[0].id.expect("mod id");
    let first_sets = storage.list_sets(first_mod_id).expect("list sets");
    let all_set = first_sets
        .iter()
        .find(|s| s.entity_type == EntityType::BuiltIn)
        .expect("built-in all set");
    let states_in_all = storage
        .list_states_in_set(all_set.id.expect("all set id"))
        .expect("list states in all set");
    let target_state_id = states_in_all[0].id.expect("target state id");

    let mut formulas = storage
        .list_formulas_for_state(target_state_id)
        .expect("list formulas");
    let primary_formula_id = formulas[0].id.expect("formula id");
    let toggled = storage
        .toggle_formula_mastered(primary_formula_id)
        .expect("toggle formula mastered");
    assert!(toggled);

    formulas[0].mastered = true;
    formulas[0].remark = "用户自定义备注".to_string();
    storage
        .update_formula(&formulas[0])
        .expect("update formula remark");

    let custom_formula_id = storage
        .add_formula(&FormulaRecord {
            id: None,
            state_id: target_state_id,
            content: "R U R' U' M' U R U' r'".to_string(),
            formatted: String::new(),
            hand: GripHand::Top,
            remark: "顺手自定义公式".to_string(),
            mastered: false,
            is_scramble: false,
            sort: 99,
            cube_mode: CubeMode::Cube3x3,
            create_time: String::new(),
        })
        .expect("add custom formula");

    // Re-running with matching version is a fast no-op
    let noop_report = storage.seed_mode(CubeMode::Cube3x3).expect("noop re-seed");
    assert_eq!(noop_report.added_states, 0);
    assert_eq!(noop_report.added_sets, 0);
    assert_eq!(noop_report.added_modules, 0);
    assert!(!noop_report.version_updated);

    // Reset preset_version_3x3 and re-run seed_mode(Cube3x3)
    storage
        .set_setting("preset_version_3x3", "0.0.0")
        .expect("reset preset version");
    let rerun_report = storage
        .seed_mode(CubeMode::Cube3x3)
        .expect("re-seed after version reset");
    assert_eq!(rerun_report.added_states, 0);
    assert_eq!(rerun_report.added_sets, 0);
    assert_eq!(rerun_report.added_modules, 0);
    assert!(rerun_report.version_updated);

    // Total state count must remain exactly 302 (zero duplicates)
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count 3x3"),
        302
    );

    // User mastery, remark, and custom formula must be intact
    assert!(storage
        .is_state_mastered(target_state_id)
        .expect("state still mastered"));
    let formulas_after = storage
        .list_formulas_for_state(target_state_id)
        .expect("list formulas after re-seed");
    let primary_after = formulas_after
        .iter()
        .find(|f| f.id == Some(primary_formula_id))
        .expect("primary formula still present");
    assert!(primary_after.mastered);
    assert_eq!(primary_after.remark, "用户自定义备注");

    let custom_after = formulas_after
        .iter()
        .find(|f| f.id == Some(custom_formula_id))
        .expect("custom formula still present");
    assert_eq!(custom_after.hand, GripHand::Top);
    assert_eq!(custom_after.remark, "顺手自定义公式");

    // Partial non-destructive restore: delete 1 state, reset version, and re-seed restores only that 1 state
    let victim_state_id = states_in_all[1].id.expect("victim state id");
    storage
        .delete_state_permanently(victim_state_id)
        .expect("delete one preset state");
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count 3x3"),
        301
    );

    storage
        .set_setting("preset_version_3x3", "0.0.0")
        .expect("reset preset version again");
    let restore_report = storage
        .seed_mode(CubeMode::Cube3x3)
        .expect("restore missing preset state");
    assert_eq!(restore_report.added_states, 1);
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count 3x3"),
        302
    );
    assert!(storage
        .is_state_mastered(target_state_id)
        .expect("user mastery still intact after partial restore"));
}

#[test]
fn test_export_import_v1_roundtrip_and_auto_snapshot() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");
    storage.seed_mode(CubeMode::Cube2x2).expect("seed 2x2");

    // Add a custom module, set, state, formula, and letter image so all 6 tables have custom data
    let custom_mod_id = storage
        .add_module(&ModuleRecord {
            id: None,
            name: "我的二阶速拧".to_string(),
            desc: "自定义扩展".to_string(),
            entity_type: EntityType::Custom,
            sort: 10,
            cube_mode: CubeMode::Cube2x2,
            color: "#6366F1".to_string(),
            folder: Some("个人训练".to_string()),
            icon_svg: Some(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="12" height="12"/></svg>"#.to_string(),
            ),
            create_time: String::new(),
        })
        .expect("add custom module");
    let custom_set_id = storage
        .add_set(&SetRecord {
            id: None,
            module_id: custom_mod_id,
            name: "核心套路".to_string(),
            desc: "高频".to_string(),
            entity_type: EntityType::Custom,
            sort: 0,
            cube_mode: CubeMode::Cube2x2,
            create_time: String::new(),
        })
        .expect("add custom set");
    let custom_state_id = storage
        .add_state(
            &StateRecord {
                id: None,
                code: "MY-2X2-01".to_string(),
                name: "自编双层换".to_string(),
                desc: "测试状态".to_string(),
                image: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/></svg>"#.to_string(),
                image_type: ImageType::Svg,
                cube_mode: CubeMode::Cube2x2,
                preset_key: None,
                create_time: String::new(),
            },
            &[custom_set_id],
        )
        .expect("add custom state");
    storage
        .add_formula(&FormulaRecord {
            id: None,
            state_id: custom_state_id,
            content: "R2 U2 R2".to_string(),
            formatted: String::new(),
            hand: GripHand::Bottom,
            remark: "备选".to_string(),
            mastered: true,
            is_scramble: false,
            sort: 0,
            cube_mode: CubeMode::Cube2x2,
            create_time: String::new(),
        })
        .expect("add custom formula");
    storage
        .upsert_letter_image(&LetterImageRecord {
            key: "2x2_R".to_string(),
            mode: CubeMode::Cube2x2,
            letter: "R".to_string(),
            image: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M1 1h14v14H1z"/></svg>"#.to_string(),
            image_type: ImageType::Svg,
            update_time: String::new(),
        })
        .expect("upsert letter image");

    let exported_json = storage.export_all_data_json().expect("export json");
    assert!(exported_json.contains("\"schemaVersion\": 1"));

    let parsed: Value = serde_json::from_str(&exported_json).expect("parse exported json");
    assert_eq!(parsed["schemaVersion"], 1);
    assert_eq!(parsed["app"], "cubebase-linux");
    assert!(parsed["exportedAt"].is_string());

    let data_obj = parsed["data"].as_object().expect("data object");
    for key in [
        "modules",
        "sets",
        "states",
        "stateSetRel",
        "formulas",
        "letterImages",
    ] {
        assert!(data_obj.contains_key(key), "missing data.{key}");
        assert!(
            !data_obj[key].as_array().expect("array").is_empty(),
            "data.{key} should be non-empty"
        );
    }

    // Mutate current database after export (plus add a solve & setting that must survive import)
    storage
        .delete_letter_image("2x2_R")
        .expect("delete letter image after export");
    storage
        .delete_module(custom_mod_id)
        .expect("delete custom module after export");
    let solve_id = storage
        .add_timer_solve(&SolveRecord {
            id: None,
            cube_mode: CubeMode::Cube2x2,
            time_ms: 4_320,
            penalty: SolvePenalty::Ok,
            scramble: "R U R' F'".to_string(),
            solution: None,
            source: Some(SolveSource::Manual),
            created_at: String::new(),
        })
        .expect("add timer solve");
    storage
        .set_setting("theme_mode", "dark")
        .expect("set setting");

    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2"),
        24
    );
    assert!(storage.list_backups().expect("list backups").is_empty());

    // Empty snapshot name must be rejected cleanly
    assert!(matches!(
        storage.create_local_snapshot("   ", "ignored"),
        Err(StorageError::InvalidInput(_))
    ));
    let manual_snap_id = storage
        .create_local_snapshot("手动快照", "导出后备份")
        .expect("create manual snapshot");
    assert!(manual_snap_id > 0);
    storage
        .delete_backup(manual_snap_id)
        .expect("cleanup manual snapshot");

    // Import exported V1 backup -> creates 1 auto snapshot and restores all 25 states + letter image
    let report: ImportReport = storage
        .import_data_json_with_snapshot(&exported_json)
        .expect("import V1 json");
    assert!(!report.legacy_adapted);
    assert!(report.snapshot_id > 0);
    assert_eq!(report.imported_states, 25);

    let backups = storage.list_backups().expect("list backups after import");
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0].id, Some(report.snapshot_id));
    let snapshot_parsed: Value =
        serde_json::from_str(&backups[0].data_json).expect("snapshot is valid JSON");
    assert_eq!(snapshot_parsed["schemaVersion"], 1);
    assert_eq!(
        snapshot_parsed["data"]["states"]
            .as_array()
            .expect("snapshot states")
            .len(),
        24
    );

    // Restored 6 tables match exported data 100%
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2"),
        25
    );
    assert!(storage
        .is_state_mastered(custom_state_id)
        .expect("mastered"));
    assert_eq!(
        storage
            .list_letter_images(Some(CubeMode::Cube2x2))
            .expect("list letter images")
            .len(),
        1
    );
    let hits = storage
        .search_states_fts(Some(CubeMode::Cube2x2), "MY-2X2-01", 10)
        .expect("fts search restored state");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].state_id, custom_state_id);

    // Timer solves & settings were not wiped by import
    let solves = storage
        .list_timer_solves(CubeMode::Cube2x2)
        .expect("list solves");
    assert_eq!(solves.len(), 1);
    assert_eq!(solves[0].id, Some(solve_id));
    assert_eq!(
        storage.get_setting("theme_mode").expect("get setting"),
        Some("dark".to_string())
    );

    // Restoring from the auto-created snapshot reverses back to the 24-state snapshot cleanly
    let rollback_report = storage
        .import_data_json_with_snapshot(&backups[0].data_json)
        .expect("restore from auto snapshot");
    assert!(!rollback_report.legacy_adapted);
    assert_eq!(rollback_report.imported_states, 24);
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2 after rollback"),
        24
    );
    assert_eq!(
        storage
            .list_backups()
            .expect("list backups after rollback")
            .len(),
        2
    );
}

#[test]
fn test_import_legacy_cubebase_flat_json_and_sanitize_xss() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");

    let xss_svg = r#"<svg onload="alert(1)" viewBox="0 0 24 24"><script>x</script><foreignObject><body xmlns="http://www.w3.org/1999/xhtml">evil</body></foreignObject><rect x="2" y="2" width="20" height="20"/></svg>"#;
    let xss_b64_svg = format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(
            r#"<svg onclick="evil()" viewBox="0 0 24 24"><script>alert(2)</script><circle cx="12" cy="12" r="6"/></svg>"#
        )
    );

    let legacy_json = serde_json::to_string(&json!({
        "modules": [
            {
                "id": 10,
                "name": "旧版模块",
                "desc": "Legacy CubeBase",
                "type": "custom",
                "sort": 0,
                "cubeMode": "3x3",
                "color": "invalid-color",
                "iconSvg": xss_svg
            }
        ],
        "sets": [
            {
                "id": 20,
                "moduleId": 10,
                "name": "全部状态",
                "type": "builtIn",
                "sort": 0,
                "cubeMode": "3x3"
            },
            {
                "id": 21,
                "moduleId": 99999,
                "name": "孤儿状态集",
                "type": "custom",
                "sort": 1,
                "cubeMode": "3x3"
            }
        ],
        "states": [
            {
                "id": 100,
                "code": "LEG-01",
                "name": "老版本状态",
                "desc": "带起手和XSS SVG",
                "image": xss_svg,
                "cubeMode": "3x3"
            },
            {
                "id": 101,
                "code": "LEG-02",
                "name": "Base64 SVG状态",
                "desc": "带Base64 XSS",
                "image": xss_b64_svg,
                "imageType": "svg",
                "cubeMode": "3x3"
            },
            {
                "id": 102,
                "code": "LEG-03",
                "name": "伪装HTML载荷",
                "desc": "应清空图片",
                "image": "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
                "imageType": "png",
                "cubeMode": "3x3"
            }
        ],
        "stateSetRel": [
            { "stateId": 100, "setId": 20, "sort": 0, "cubeMode": "3x3" },
            { "stateId": 101, "setId": 20, "sort": 1, "cubeMode": "3x3" },
            { "stateId": 102, "setId": 20, "sort": 2, "cubeMode": "3x3" },
            { "stateId": 88888, "setId": 20, "sort": 3, "cubeMode": "3x3" }
        ],
        "formulas": [
            {
                "stateId": 100,
                "content": "R U R' U'",
                "hand": "上起手",
                "remark": "中文起手兼容",
                "mastered": true,
                "cubeMode": "3x3"
            },
            {
                "stateId": 101,
                "content": "R' U' R U",
                "hand": "中起手",
                "cubeMode": "3x3"
            },
            {
                "stateId": 102,
                "content": "F R U R' U' F'",
                "hand": "下起手",
                "cubeMode": "3x3"
            },
            {
                "stateId": 77777,
                "content": "U2",
                "hand": "上起手",
                "cubeMode": "3x3"
            }
        ],
        "letterImages": [
            {
                "key": "3x3_R",
                "mode": "3x3",
                "letter": "R",
                "image": xss_svg,
                "imageType": "svg"
            },
            {
                "key": "3x3_U",
                "mode": "3x3",
                "letter": "U",
                "image": "data:text/html;base64,PGh0bWw+",
                "imageType": "png"
            }
        ]
    }))
    .expect("serialize legacy json");

    let report = storage
        .import_data_json_with_snapshot(&legacy_json)
        .expect("import legacy flat json");
    assert!(report.legacy_adapted);
    assert_eq!(report.imported_states, 3);
    assert!(report.snapshot_id > 0);

    // Module icon sanitized & invalid color normalized
    let mods = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list modules");
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0].color, "#2563EB");
    let mod_icon = mods[0].icon_svg.as_deref().expect("sanitized icon svg");
    assert!(!mod_icon.contains("<script"));
    assert!(!mod_icon.contains("onload"));
    assert!(!mod_icon.contains("foreignObject"));
    assert!(mod_icon.contains("<rect"));

    // Orphan set 99999 was skipped
    assert_eq!(storage.list_sets(10).expect("list sets").len(), 1);

    // State 100 XSS stripped, safe rect kept
    let s100 = storage
        .get_state(100)
        .expect("get state 100")
        .expect("state 100 exists");
    assert_eq!(s100.image_type, ImageType::Svg);
    assert!(!s100.image.contains("<script"));
    assert!(!s100.image.contains("onload"));
    assert!(!s100.image.contains("foreignObject"));
    assert!(s100.image.contains("<rect"));

    // State 101 base64 SVG decoded and sanitized
    let s101 = storage
        .get_state(101)
        .expect("get state 101")
        .expect("state 101 exists");
    assert_eq!(s101.image_type, ImageType::Svg);
    assert!(!s101.image.contains("<script"));
    assert!(!s101.image.contains("onclick"));
    assert!(s101.image.contains("<circle"));

    // State 102 fake data:text/html cleared
    let s102 = storage
        .get_state(102)
        .expect("get state 102")
        .expect("state 102 exists");
    assert_eq!(s102.image_type, ImageType::Empty);
    assert!(s102.image.is_empty());

    // Chinese grip hand normalized to GripHand::Top / Middle / Bottom
    let f100 = storage
        .list_formulas_for_state(100)
        .expect("list formulas 100");
    assert_eq!(f100.len(), 1);
    assert_eq!(f100[0].hand, GripHand::Top);
    assert!(f100[0].mastered);

    let f101 = storage
        .list_formulas_for_state(101)
        .expect("list formulas 101");
    assert_eq!(f101[0].hand, GripHand::Middle);

    let f102 = storage
        .list_formulas_for_state(102)
        .expect("list formulas 102");
    assert_eq!(f102[0].hand, GripHand::Bottom);

    // Letter images: 3x3_R sanitized, malicious 3x3_U dropped
    let letters = storage
        .list_letter_images(Some(CubeMode::Cube3x3))
        .expect("list letter images");
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].key, "3x3_R");
    assert!(!letters[0].image.contains("<script"));
    assert!(!letters[0].image.contains("onload"));
    assert!(letters[0].image.contains("<rect"));
}

#[test]
fn test_import_invalid_or_empty_json_is_non_destructive() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");
    storage.seed_mode(CubeMode::Cube2x2).expect("seed 2x2");

    let initial_modules = storage
        .list_modules(CubeMode::Cube2x2)
        .expect("list modules")
        .len();
    let initial_states = count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2");
    let initial_first_state_id = storage
        .search_states_fts(Some(CubeMode::Cube2x2), "Sune", 5)
        .expect("find Sune")[0]
        .state_id;
    let initial_formulas_count = storage
        .list_formulas_for_state(initial_first_state_id)
        .expect("list formulas")
        .len();

    for bad_input in [
        "",
        "not json {{{",
        "{}",
        "[]",
        r#"{"schemaVersion": 1, "data": {}}"#,
        r#"{"modules": [], "states": []}"#,
    ] {
        assert!(
            storage.import_data_json_with_snapshot(bad_input).is_err(),
            "expected error for input: {bad_input}"
        );
    }

    // Zero DB changes and zero spurious snapshots created
    assert_eq!(
        storage
            .list_modules(CubeMode::Cube2x2)
            .expect("list modules after bad imports")
            .len(),
        initial_modules
    );
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2"),
        initial_states
    );
    assert_eq!(
        storage
            .list_formulas_for_state(initial_first_state_id)
            .expect("list formulas after bad imports")
            .len(),
        initial_formulas_count
    );
    assert!(storage
        .list_backups()
        .expect("no snapshots created on rejected imports")
        .is_empty());
}

#[test]
fn test_seed_restores_missing_builtins_even_after_custom_only_import() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");
    // Simulate a DB that already has preset_version_2x2 recorded in settings.
    storage.seed_mode(CubeMode::Cube2x2).expect("initial seed");
    assert!(storage
        .get_setting("preset_version_2x2")
        .expect("get version")
        .is_some());

    // Import a backup containing ONLY custom 2x2 records (0 builtIn modules).
    let custom_only_backup = serde_json::to_string(&json!({
        "schemaVersion": 1,
        "app": "cubebase-linux",
        "exportedAt": "2026-12-12T12:00:00Z",
        "data": {
            "modules": [
                {
                    "id": 500,
                    "name": "自定义二阶扩展",
                    "desc": "仅含自定义模块",
                    "type": "custom",
                    "sort": 0,
                    "cubeMode": "2x2",
                    "color": "#10B981"
                }
            ],
            "sets": [
                {
                    "id": 501,
                    "moduleId": 500,
                    "name": "个人常用",
                    "desc": "",
                    "type": "custom",
                    "sort": 0,
                    "cubeMode": "2x2"
                }
            ],
            "states": [
                {
                    "id": 502,
                    "code": "CUSTOM-2X2-01",
                    "name": "自定义二阶态",
                    "desc": "应与预置共存",
                    "image": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><rect width=\"10\" height=\"10\"/></svg>",
                    "imageType": "svg",
                    "cubeMode": "2x2"
                }
            ],
            "stateSetRel": [
                { "id": 503, "stateId": 502, "setId": 501, "sort": 0, "cubeMode": "2x2" }
            ],
            "formulas": [
                {
                    "id": 504,
                    "stateId": 502,
                    "content": "R U R' U'",
                    "hand": "middle",
                    "cubeMode": "2x2"
                }
            ],
            "letterImages": []
        }
    }))
    .expect("serialize custom-only backup");

    let import_report = storage
        .import_data_json_with_snapshot(&custom_only_backup)
        .expect("import custom-only backup");
    assert_eq!(import_report.imported_states, 1);
    assert_eq!(
        storage
            .list_modules(CubeMode::Cube2x2)
            .expect("only custom module exists")
            .len(),
        1
    );

    // Re-running seed_mode must NOT short-circuit on custom modules; it must restore all 24 built-in states.
    let seed_report = storage
        .seed_mode(CubeMode::Cube2x2)
        .expect("restore built-in 2x2 presets");
    assert!(seed_report.added_modules > 0);
    assert_eq!(seed_report.added_states, 24);
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube2x2).expect("count 2x2"),
        25
    );

    // Subsequent seed_mode is a fast no-op once built-in modules exist.
    let second_report = storage
        .seed_mode(CubeMode::Cube2x2)
        .expect("idempotent second seed");
    assert_eq!(second_report, SeedReport::default());
}

#[test]
fn test_backup_import_normalizes_blank_formulas_letter_fallback_hex_and_trimmed_types() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");
    let valid_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="12" height="12"/></svg>"#;

    let backup_json = serde_json::to_string(&json!({
        "modules": [
            {
                "id": 1,
                "name": "内置模块空白类型",
                "type": "  builtIn  ",
                "cubeMode": "3x3",
                "color": " #abc "
            },
            {
                "id": 2,
                "name": "五位非法Hex模块",
                "type": " custom ",
                "cubeMode": "3x3",
                "color": "#12345"
            },
            {
                "id": 3,
                "name": "七位非法Hex模块",
                "type": "custom",
                "cubeMode": "2x2",
                "color": "#1234567"
            },
            {
                "id": 4,
                "name": "八位合法Hex模块",
                "type": "custom",
                "cubeMode": "2x2",
                "color": "#11223344"
            }
        ],
        "sets": [
            {
                "id": 10,
                "moduleId": 1,
                "name": "全部状态",
                "type": "\tbuiltIn\n",
                "cubeMode": "3x3"
            },
            {
                "id": 11,
                "moduleId": 4,
                "name": "全部状态",
                "type": "custom",
                "cubeMode": "2x2"
            }
        ],
        "states": [
            {
                "id": 100,
                "code": "EDGE-01",
                "name": "空白公式过滤态",
                "cubeMode": "3x3"
            }
        ],
        "stateSetRel": [
            { "stateId": 100, "setId": 10, "cubeMode": "3x3" }
        ],
        "formulas": [
            { "stateId": 100, "content": "", "cubeMode": "3x3" },
            { "stateId": 100, "content": "   \t\n ", "cubeMode": "3x3" },
            { "stateId": 100, "cubeMode": "3x3" },
            { "stateId": 100, "content": " R U R' ", "cubeMode": "3x3" }
        ],
        "letterImages": [
            {
                "key": " R' ",
                "mode": "3x3",
                "image": valid_svg,
                "imageType": "svg"
            },
            {
                "key": " U2 ",
                "mode": "2x2",
                "letter": "   ",
                "image": valid_svg,
                "imageType": "svg"
            },
            {
                "key": "   ",
                "mode": "3x3",
                "letter": "  ",
                "image": valid_svg,
                "imageType": "svg"
            },
            {
                "key": "4x4_Rw",
                "image": valid_svg,
                "imageType": "svg"
            }
        ]
    }))
    .expect("serialize normalization backup");

    storage
        .import_data_json_with_snapshot(&backup_json)
        .expect("import normalization backup");

    // Trimmed "builtIn" type and CSS hex color length checks.
    let mods_3x3 = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list 3x3 modules");
    assert_eq!(mods_3x3.len(), 2);
    assert_eq!(mods_3x3[0].entity_type, EntityType::BuiltIn);
    assert_eq!(mods_3x3[0].color, "#abc");
    assert!(matches!(
        storage.delete_module(1),
        Err(StorageError::Forbidden(_))
    ));
    assert_eq!(mods_3x3[1].entity_type, EntityType::Custom);
    assert_eq!(mods_3x3[1].color, "#2563EB");

    let mods_2x2 = storage
        .list_modules(CubeMode::Cube2x2)
        .expect("list 2x2 modules");
    assert_eq!(mods_2x2[0].color, "#2563EB");
    assert_eq!(mods_2x2[1].color, "#11223344");

    let sets_m1 = storage.list_sets(1).expect("list sets for module 1");
    assert_eq!(sets_m1[0].entity_type, EntityType::BuiltIn);
    assert!(matches!(
        storage.delete_set(10),
        Err(StorageError::Forbidden(_))
    ));

    // Blank/missing formula content entries were skipped; only the valid formula was stored.
    let formulas = storage
        .list_formulas_for_state(100)
        .expect("list formulas for state 100");
    assert_eq!(formulas.len(), 1);
    assert_eq!(formulas[0].content, "R U R'");
    assert_eq!(formulas[0].formatted, "R U R'");

    // Letter images fell back to trimmed_key when split_mode_prefix was None and letter absent/blank.
    let all_letters = storage
        .list_letter_images(None)
        .expect("list all letter images");
    assert_eq!(all_letters.len(), 3);
    assert!(all_letters
        .iter()
        .any(|li| li.key == "3x3_R'" && li.mode == CubeMode::Cube3x3 && li.letter == "R'"));
    assert!(all_letters
        .iter()
        .any(|li| li.key == "2x2_U2" && li.mode == CubeMode::Cube2x2 && li.letter == "U2"));
    assert!(all_letters
        .iter()
        .any(|li| li.key == "4x4_Rw" && li.mode == CubeMode::Cube4x4 && li.letter == "Rw"));
}

#[test]
fn test_restore_presets_after_clearing_version_to_empty_restores_deleted_state_and_keeps_mastery() {
    let mut storage = Storage::open_in_memory().expect("open memory storage");
    storage.seed_mode(CubeMode::Cube3x3).expect("seed 3x3");

    let mods = storage
        .list_modules(CubeMode::Cube3x3)
        .expect("list 3x3 modules");
    let first_mod_id = mods[0].id.expect("module id");
    let sets = storage.list_sets(first_mod_id).expect("list sets");
    let all_set = sets
        .iter()
        .find(|s| s.entity_type == EntityType::BuiltIn)
        .expect("built-in all set");
    let states = storage
        .list_states_in_set(all_set.id.expect("set id"))
        .expect("list states");

    let untouched_id = states[0].id.expect("untouched state id");
    let deleted_state = &states[1];
    let deleted_id = deleted_state.id.expect("deleted state id");
    let deleted_code = deleted_state.code.clone();

    let untouched_formulas = storage
        .list_formulas_for_state(untouched_id)
        .expect("list untouched formulas");
    let primary_fid = untouched_formulas
        .iter()
        .find(|f| !f.is_scramble)
        .and_then(|f| f.id)
        .expect("primary non-scramble formula id");
    assert!(storage
        .toggle_formula_mastered(primary_fid)
        .expect("mark mastered"));

    // Delete a built-in state; without clearing preset_version_3x3, seed_mode short-circuits.
    storage
        .delete_state_permanently(deleted_id)
        .expect("delete built-in state");
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count after delete"),
        301
    );
    let short_circuit = storage.seed_mode(CubeMode::Cube3x3).expect("short circuit");
    assert_eq!(short_circuit.added_states, 0);

    // Clear preset_version_3x3 to "" (matching SettingsView::handle_restore_presets) and re-seed.
    storage
        .set_setting("preset_version_3x3", "")
        .expect("clear preset_version_3x3");
    let restored = storage
        .seed_mode(CubeMode::Cube3x3)
        .expect("restore presets");
    assert_eq!(restored.added_states, 1);
    assert!(restored.version_updated);
    assert_eq!(
        count_states_for_mode(&storage, CubeMode::Cube3x3).expect("count after restore"),
        302
    );
    assert!(!storage
        .get_setting("preset_version_3x3")
        .expect("read restored version")
        .unwrap_or_default()
        .is_empty());

    // Deleted built-in state is back and searchable, while user mastery on untouched state remains.
    let restored_hits = storage
        .search_states_fts(Some(CubeMode::Cube3x3), &deleted_code, 10)
        .expect("search restored state");
    assert!(restored_hits.iter().any(|h| h.code == deleted_code));
    assert!(storage
        .is_state_mastered(untouched_id)
        .expect("untouched state keeps user mastery"));
}
