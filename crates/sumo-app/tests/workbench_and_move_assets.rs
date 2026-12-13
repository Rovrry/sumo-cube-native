use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk4::prelude::TextureExt;
use sumo_app::app_state::{AppState, StateEvent};
use sumo_app::config::AppConfig;
use sumo_app::move_assets::{
    normalize_svg_viewbox, render_move_icon_texture, resolve_move_assets_root,
    resolve_move_svg_path,
};
use sumo_app::svg_cache::{render_svg_to_pixbuf, MAX_CACHE_BYTES};
use sumo_app::ui::dialogs::{jump_to_state_in_app, render_state_image_texture};
use sumo_core::cube::color_scheme::{build_color_palette, get_valid_front_colors};
use sumo_core::legend::svg_sanitizer::sanitize_svg;
use sumo_core::{
    mode_letters, CubeMode, EntityType, ImageType, LetterImageRecord, ModuleRecord, SetRecord,
    StateRecord, WcaColorId,
};
use sumo_storage::Storage;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("sumo_workbench_test_{label}_{pid}_{seq}"))
}

#[test]
fn test_all_228_move_svgs_resolve_and_rasterize_including_3x3_wide_and_aliases() {
    let root = resolve_move_assets_root().expect("assets/cube-moves root must resolve");
    assert!(root.is_dir());

    let mut total_checked = 0usize;
    for mode in CubeMode::ALL {
        let letters = mode_letters(mode);
        for &tok in letters {
            let path = resolve_move_svg_path(tok, mode)
                .unwrap_or_else(|| panic!("missing SVG asset for ({mode}, {tok})"));
            assert!(path.is_file(), "expected file at {}", path.display());

            if mode == CubeMode::Cube3x3
                && matches!(
                    tok.as_bytes().first(),
                    Some(b'r' | b'l' | b'u' | b'd' | b'f' | b'b')
                )
            {
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .expect("valid utf8 filename");
                assert!(
                    file_name.contains("双层.svg"),
                    "expected 3x3 wide move filename with 双层 suffix, got {file_name}"
                );
            }

            let raw_svg = fs::read_to_string(&path).expect("read move SVG");
            let normalized = normalize_svg_viewbox(&raw_svg);
            assert!(
                normalized.to_ascii_lowercase().contains("viewbox="),
                "normalized SVG for ({mode}, {tok}) should include viewBox"
            );
            let sanitized = sanitize_svg(&normalized)
                .unwrap_or_else(|| panic!("sanitize_svg rejected ({mode}, {tok})"));
            let pixbuf = render_svg_to_pixbuf(&sanitized, 36, 36)
                .unwrap_or_else(|| panic!("PixbufLoader failed for ({mode}, {tok})"));
            assert_eq!(pixbuf.width(), 36);
            assert_eq!(pixbuf.height(), 36);

            total_checked += 1;
        }
    }
    assert_eq!(total_checked, 36 + 72 + 120);

    // Verify canonical alias normalization resolves to the expected SVG filenames.
    let alias_2r = resolve_move_svg_path("2R", CubeMode::Cube4x4).expect("4x4 2R -> MR");
    assert!(alias_2r.ends_with("4x4/MR.svg"));

    let alias_prime2 = resolve_move_svg_path("R'2", CubeMode::Cube3x3).expect("3x3 R'2 -> R2'");
    assert!(alias_prime2.ends_with("3x3/R2'.svg"));

    let alias_lower_m = resolve_move_svg_path("m'", CubeMode::Cube3x3).expect("3x3 m' -> M'");
    assert!(alias_lower_m.ends_with("3x3/M'.svg"));

    // Non-move tokens return None gracefully.
    assert!(resolve_move_svg_path("(", CubeMode::Cube3x3).is_none());
    assert!(resolve_move_svg_path(")", CubeMode::Cube3x3).is_none());
    assert!(resolve_move_svg_path("3", CubeMode::Cube3x3).is_none());
    assert!(resolve_move_svg_path("r", CubeMode::Cube2x2).is_none());
}

#[test]
fn test_move_icon_texture_and_wca_24_palettes_respect_8mib_lru_cap() {
    let tmp_dir = unique_temp_dir("move_cache");
    let config_path = tmp_dir.join("config.toml");

    let mut storage = Storage::open_in_memory().expect("open memory sqlite");
    storage.seed_mode(CubeMode::Cube3x3).expect("seed 3x3");

    // Register a custom SVG override for 3x3 "R" to verify override precedence.
    let custom_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#0EA5E9"/></svg>"##;
    storage
        .upsert_letter_image(&LetterImageRecord {
            key: "3x3_R".to_string(),
            mode: CubeMode::Cube3x3,
            letter: "R".to_string(),
            image: custom_svg.to_string(),
            image_type: ImageType::Svg,
            update_time: String::new(),
        })
        .expect("upsert letter image");

    let state = AppState::new(storage, AppConfig::default(), config_path);
    let overrides = state
        .borrow()
        .storage
        .list_letter_images(Some(CubeMode::Cube3x3))
        .expect("list overrides");

    let tex_override = render_move_icon_texture(&state, "R", CubeMode::Cube3x3, &overrides, 36)
        .expect("custom R override should render");
    assert_eq!(tex_override.width(), 36);
    assert_eq!(tex_override.height(), 36);

    // Render every 3x3 move icon and verify cache strictly obeys 8 MiB ceiling.
    for &tok in mode_letters(CubeMode::Cube3x3) {
        let tex = render_move_icon_texture(&state, tok, CubeMode::Cube3x3, &overrides, 36)
            .unwrap_or_else(|| panic!("move {tok} should render"));
        assert_eq!(tex.width(), 36);
    }

    // Render a seeded state SVG across all 24 WCA orientations (6 bottom x 4 fronts).
    let state_rec = {
        let guard = state.borrow();
        let set_id = guard.selected_set_id.expect("selected set");
        guard
            .storage
            .list_states_in_set(set_id)
            .expect("list states")
            .into_iter()
            .next()
            .expect("at least one seeded state")
    };

    let mut rendered_palettes = 0usize;
    for bottom in WcaColorId::ALL {
        for &front in get_valid_front_colors(bottom) {
            let palette = build_color_palette(bottom, Some(front));
            let tex = render_state_image_texture(
                &state,
                &state_rec.image,
                state_rec.image_type,
                state_rec.cube_mode,
                &palette,
                96,
            )
            .expect("24-orientation remapped SVG should render");
            assert_eq!(tex.width(), 96);
            assert_eq!(tex.height(), 96);
            rendered_palettes += 1;
        }
    }
    assert_eq!(rendered_palettes, 24);

    // Empty/blank fallback also renders cleanly without panicking.
    let blank_tex = render_state_image_texture(
        &state,
        "",
        ImageType::Empty,
        CubeMode::Cube4x4,
        &state.palette(),
        92,
    )
    .expect("blank template fallback should render");
    assert_eq!(blank_tex.width(), 92);

    assert!(state.borrow().svg_cache.current_bytes() <= MAX_CACHE_BYTES);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_jump_to_state_switches_mode_module_set_and_prefers_builtin_all_set() {
    let tmp_dir = unique_temp_dir("jump");
    let config_path = tmp_dir.join("config.toml");

    let mut storage = Storage::open_in_memory().expect("open memory sqlite");
    for mode in CubeMode::ALL {
        storage.seed_mode(mode).expect("seed mode");
    }

    // Find a 4x4 state and a 2x2 state plus create a custom module/set/state.
    let hits_4x4 = storage
        .search_states_fts(Some(CubeMode::Cube4x4), "PARITY", 10)
        .expect("search 4x4");
    let target_4x4 = hits_4x4.first().expect("4x4 parity state").state_id;

    let custom_mod_id = storage
        .add_module(&ModuleRecord {
            id: None,
            name: "My Custom Method".to_string(),
            desc: String::new(),
            entity_type: EntityType::Custom,
            sort: 99,
            cube_mode: CubeMode::Cube2x2,
            color: "#10B981".to_string(),
            folder: None,
            icon_svg: None,
            create_time: String::new(),
        })
        .expect("add custom module");
    let custom_set_id = storage
        .add_set(&SetRecord {
            id: None,
            module_id: custom_mod_id,
            name: "Custom Only Set".to_string(),
            desc: String::new(),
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
                code: "C-201".to_string(),
                name: "Custom 2x2 Case".to_string(),
                desc: String::new(),
                image: String::new(),
                image_type: ImageType::Empty,
                cube_mode: CubeMode::Cube2x2,
                preset_key: None,
                create_time: String::new(),
            },
            &[custom_set_id],
        )
        .expect("add custom state");

    let state = AppState::new(storage, AppConfig::default(), config_path);
    assert_eq!(state.borrow().current_mode, CubeMode::Cube3x3);

    let events: Rc<RefCell<Vec<StateEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_clone = Rc::clone(&events);
    let sub_id = state.subscribe(move |ev| events_clone.borrow_mut().push(ev));

    // Jump from 3x3 to 4x4 state
    jump_to_state_in_app(&state, CubeMode::Cube4x4, target_4x4)
        .expect("jump to 4x4 state should succeed");
    {
        let guard = state.borrow();
        assert_eq!(guard.current_mode, CubeMode::Cube4x4);
        assert_eq!(guard.selected_state_id, Some(target_4x4));
        let sets = guard
            .storage
            .list_sets(guard.selected_module_id.expect("module selected"))
            .expect("list sets");
        let chosen_set = sets
            .iter()
            .find(|s| s.id == guard.selected_set_id)
            .expect("set selected");
        assert_eq!(chosen_set.entity_type, EntityType::BuiltIn);
    }
    assert!(events.borrow().contains(&StateEvent::ModeChanged));
    assert!(events.borrow().contains(&StateEvent::SelectionChanged));

    // Jump to custom 2x2 state (only belongs to a custom set)
    events.borrow_mut().clear();
    jump_to_state_in_app(&state, CubeMode::Cube2x2, custom_state_id)
        .expect("jump to custom 2x2 state should succeed");
    {
        let guard = state.borrow();
        assert_eq!(guard.current_mode, CubeMode::Cube2x2);
        assert_eq!(guard.selected_module_id, Some(custom_mod_id));
        assert_eq!(guard.selected_set_id, Some(custom_set_id));
        assert_eq!(guard.selected_state_id, Some(custom_state_id));
    }

    // Nonexistent state returns Err without panicking or corrupting selection
    let missing = jump_to_state_in_app(&state, CubeMode::Cube3x3, 999_999);
    assert!(missing.is_err());
    assert_eq!(state.borrow().selected_state_id, Some(custom_state_id));

    state.unsubscribe(sub_id);
    let _ = fs::remove_dir_all(&tmp_dir);
}
