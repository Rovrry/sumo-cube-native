use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sumo_app::app_state::AppState;
use sumo_app::config::AppConfig;
use sumo_app::ui::cube3d_widget::{
    clamp_frame_delta_ms, format_step_counter, select_primary_formula, theme_clear_rgba,
};
use sumo_app::ui::dialogs::jump_to_state_in_app;
use sumo_app::ui::legend_painter::{
    detect_template_variant, export_painted_svg, import_external_legend_bytes, parse_hex_rgb,
    parse_svg_cell_fills, read_bounded_local_legend_file, viewbox_layout_metrics,
    widget_to_viewbox_coords, BLANK_FILL_HEX, LEGEND_VIEWBOX_SIZE, MASK_FILL_HEX,
    MAX_EXTERNAL_IMAGE_BYTES, PAINTER_CANVAS_PADDING,
};
use sumo_app::ui::search_dialog::{format_hit_subtitle, next_list_selection_index, SearchScope};
use sumo_app::ui::workbench::detail_pane::select_primary_formula_id;
use sumo_core::cube::color_scheme::build_color_palette;
use sumo_core::legend::svg_generator::{legend_template_hitboxes, LegendTemplateVariant};
use sumo_core::{AppLocale, CubeMode, FormulaRecord, GripHand, ImageType, WcaColorId};
use sumo_storage::{SearchHit, Storage};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("sumo_task5_test_{label}_{pid}_{seq}"))
}

#[test]
fn test_cube3d_helpers_clear_rgba_delta_clamp_and_primary_formula() {
    assert_eq!(theme_clear_rgba(false), [0.945, 0.961, 0.976, 1.0]);
    assert_eq!(theme_clear_rgba(true), [0.071, 0.094, 0.149, 1.0]);

    assert_eq!(clamp_frame_delta_ms(None, 1_000_000), 0.0);
    assert_eq!(clamp_frame_delta_ms(Some(1_000_000), 900_000), 0.0);
    assert_eq!(clamp_frame_delta_ms(Some(1_000_000), 1_016_000), 16.0);
    assert_eq!(clamp_frame_delta_ms(Some(1_000_000), 9_000_000), 50.0);

    assert_eq!(format_step_counter(4, 15), "4 / 15");

    let empty: Vec<FormulaRecord> = Vec::new();
    assert_eq!(select_primary_formula(&empty), "");

    let scramble_only = vec![FormulaRecord {
        id: Some(1),
        state_id: 1,
        content: "R U R'".to_string(),
        formatted: "R U R'".to_string(),
        hand: GripHand::Middle,
        remark: String::new(),
        mastered: false,
        is_scramble: true,
        sort: 0,
        cube_mode: CubeMode::Cube3x3,
        create_time: String::new(),
    }];
    assert_eq!(select_primary_formula(&scramble_only), "R U R'");

    let with_primary = vec![
        scramble_only[0].clone(),
        FormulaRecord {
            id: Some(2),
            state_id: 1,
            content: "RUR'U'".to_string(),
            formatted: "R U R' U'".to_string(),
            hand: GripHand::Middle,
            remark: String::new(),
            mastered: true,
            is_scramble: false,
            sort: 1,
            cube_mode: CubeMode::Cube3x3,
            create_time: String::new(),
        },
        FormulaRecord {
            id: Some(3),
            state_id: 1,
            content: "F R U R' U' F'".to_string(),
            formatted: "F R U R' U' F'".to_string(),
            hand: GripHand::Middle,
            remark: String::new(),
            mastered: false,
            is_scramble: false,
            sort: 2,
            cube_mode: CubeMode::Cube3x3,
            create_time: String::new(),
        },
    ];
    assert_eq!(select_primary_formula(&with_primary), "R U R' U'");
    assert_eq!(select_primary_formula_id(&empty), None);
    assert_eq!(select_primary_formula_id(&scramble_only), Some(1));
    assert_eq!(select_primary_formula_id(&with_primary), Some(2));
}

#[test]
fn test_legend_painter_coordinate_mapping_hitbox_painting_and_svg_roundtrip() {
    // Non-square widget (400x300) with 14px padding -> side = 300 - 28 = 272
    let (ox, oy, side) =
        viewbox_layout_metrics(400.0, 300.0, PAINTER_CANVAS_PADDING).expect("valid metrics");
    assert!((side - 272.0).abs() < 1e-6);
    assert!((ox - 64.0).abs() < 1e-6);
    assert!((oy - 14.0).abs() < 1e-6);

    // Center of widget maps to exact center of 120x120 SVG viewBox (60, 60)
    let center = widget_to_viewbox_coords(200.0, 150.0, 400.0, 300.0, PAINTER_CANVAS_PADDING)
        .expect("center inside viewBox");
    assert!((center.0 - 60.0).abs() < 1e-6);
    assert!((center.1 - 60.0).abs() < 1e-6);

    // Click outside square canvas margin returns None
    assert!(widget_to_viewbox_coords(10.0, 150.0, 400.0, 300.0, PAINTER_CANVAS_PADDING).is_none());
    assert!(widget_to_viewbox_coords(10.0, 10.0, 20.0, 20.0, PAINTER_CANVAS_PADDING).is_none());

    // Paint TopView center cell U4 (in 3x3) and side bar BT0
    let top_hitboxes = legend_template_hitboxes(CubeMode::Cube3x3, LegendTemplateVariant::TopView);
    let u4_hit = top_hitboxes
        .iter()
        .find(|hb| hb.contains_point(center.0, center.1))
        .expect("center point should hit U4 on 3x3 TopView");
    assert_eq!(u4_hit.cell_id, "U4");

    let mut fills = HashMap::new();
    fills.insert("U4".to_string(), "#FACC15".to_string());
    fills.insert("BT0".to_string(), MASK_FILL_HEX.to_string());

    let exported = export_painted_svg(CubeMode::Cube3x3, LegendTemplateVariant::TopView, &fills)
        .expect("exported painted SVG should pass sanitizer");
    assert_eq!(
        detect_template_variant(&exported),
        Some(LegendTemplateVariant::TopView)
    );
    let reparsed = parse_svg_cell_fills(&exported);
    assert_eq!(reparsed.get("U4").map(String::as_str), Some("#FACC15"));
    assert_eq!(reparsed.get("BT0").map(String::as_str), Some(MASK_FILL_HEX));
    assert_eq!(reparsed.get("U0").map(String::as_str), Some(BLANK_FILL_HEX));

    // Verify FullNet variant detection and roundtrip
    let iso_hitboxes = legend_template_hitboxes(CubeMode::Cube2x2, LegendTemplateVariant::FullNet);
    assert_eq!(iso_hitboxes.len(), 12);
    let (bx, by, bw, bh) = iso_hitboxes[0].bounds();
    let probe = (bx + bw * 0.5, by + bh * 0.5);
    assert!(iso_hitboxes[0].contains_point(probe.0, probe.1));

    let mut iso_fills = HashMap::new();
    iso_fills.insert("U0".to_string(), "#22C55E".to_string());
    iso_fills.insert("F0".to_string(), "#EF4444".to_string());
    let iso_svg = export_painted_svg(
        CubeMode::Cube2x2,
        LegendTemplateVariant::FullNet,
        &iso_fills,
    )
    .expect("FullNet export should sanitize cleanly");
    assert_eq!(
        detect_template_variant(&iso_svg),
        Some(LegendTemplateVariant::FullNet)
    );

    // Verify hex color parsing including short #RGB
    assert!(parse_hex_rgb("#FACC15").is_some());
    assert_eq!(parse_hex_rgb("#fff"), Some((1.0, 1.0, 1.0)));
    assert!(parse_hex_rgb("not-a-color").is_none());

    let _ = LEGEND_VIEWBOX_SIZE;
}

#[test]
fn test_external_legend_import_sanitizes_svg_and_encodes_valid_rasters() {
    // 1. SVG with XSS script tag gets stripped cleanly
    let dirty_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><script>alert(1)</script><rect width="100" height="100" fill="#22C55E" onclick="evil()"/></svg>"##;
    let (clean_svg, svg_type) =
        import_external_legend_bytes("custom_case.svg", dirty_svg).expect("clean SVG accepted");
    assert_eq!(svg_type, ImageType::Svg);
    assert!(!clean_svg.contains("<script"));
    assert!(!clean_svg.contains("onclick"));
    assert!(clean_svg.contains("#22C55E"));

    // 2. Valid PNG signature encodes to base64 data:image/png;base64,...
    let png_bytes = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
    let (png_uri, png_type) =
        import_external_legend_bytes("photo.png", &png_bytes).expect("valid PNG accepted");
    assert_eq!(png_type, ImageType::Png);
    assert!(png_uri.starts_with("data:image/png;base64,"));

    // 3. Valid JPEG and WebP signatures
    let jpg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    let (jpg_uri, jpg_type) =
        import_external_legend_bytes("photo.JPEG", &jpg_bytes).expect("valid JPEG accepted");
    assert_eq!(jpg_type, ImageType::Jpeg);
    assert!(jpg_uri.starts_with("data:image/jpeg;base64,"));

    let webp_bytes = *b"RIFF\x24\x00\x00\x00WEBPVP8 ";
    let (webp_uri, webp_type) =
        import_external_legend_bytes("sticker.webp", &webp_bytes).expect("valid WebP accepted");
    assert_eq!(webp_type, ImageType::Webp);
    assert!(webp_uri.starts_with("data:image/webp;base64,"));

    // 4. Spoofed .png containing HTML/text must fail magic check
    assert!(import_external_legend_bytes("fake.png", b"<html>not a png</html>").is_err());
    // 5. Unsupported extension or empty payload rejected
    assert!(import_external_legend_bytes("bad.exe", &[0x4D, 0x5A]).is_err());
    assert!(import_external_legend_bytes("empty.png", &[]).is_err());

    // 6. Local file pre-read size guard rejects oversized (>5 MiB) files via metadata
    let tmp_dir = unique_temp_dir("legend_size");
    fs::create_dir_all(&tmp_dir).expect("create temp dir");

    let small_path = tmp_dir.join("small.png");
    fs::write(&small_path, png_bytes).expect("write small png");
    let small_read = read_bounded_local_legend_file(&small_path).expect("small file reads");
    assert_eq!(small_read, png_bytes);

    let big_path = tmp_dir.join("oversized.png");
    let big_file = fs::File::create(&big_path).expect("create sparse big file");
    big_file
        .set_len((MAX_EXTERNAL_IMAGE_BYTES as u64) + 1)
        .expect("set oversized length");
    let big_err = read_bounded_local_legend_file(&big_path).expect_err("oversized file rejected");
    assert!(big_err.contains("5 MiB"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_search_dialog_navigation_scope_subtitle_and_fts_jump() {
    assert_eq!(next_list_selection_index(None, 0, 1), None);
    assert_eq!(next_list_selection_index(Some(0), 5, -1), Some(0));
    assert_eq!(next_list_selection_index(Some(0), 5, 1), Some(1));
    assert_eq!(next_list_selection_index(Some(4), 5, 1), Some(4));
    assert_eq!(next_list_selection_index(Some(3), 5, -2), Some(1));

    assert_eq!(SearchScope::AllModes.as_filter_mode(), None);
    assert_eq!(
        SearchScope::CurrentMode(CubeMode::Cube4x4).as_filter_mode(),
        Some(CubeMode::Cube4x4)
    );

    // Verify subtitle remaps WCA color terminology according to active bottom/front orientation
    let yellow_bottom_palette = build_color_palette(WcaColorId::Yellow, Some(WcaColorId::Green));
    let hit = SearchHit {
        state_id: 42,
        cube_mode: CubeMode::Cube3x3,
        code: "OLL-21".to_string(),
        name: "十字双头灯".to_string(),
        desc: "顶面黄色十字".to_string(),
        formulas_text: "R U2 R' U' R U R' U' R U' R'".to_string(),
        mastered: true,
    };
    let subtitle = format_hit_subtitle(&hit, &yellow_bottom_palette, AppLocale::ZhCn);
    assert!(subtitle.contains("R U2 R' U'"));
    assert!(subtitle.contains("顶面白色十字"));

    // End-to-end FTS5 query (including apostrophe R' U2 and CJK) -> jump_to_state_in_app
    let tmp_dir = unique_temp_dir("search");
    let config_path = tmp_dir.join("config.toml");

    let mut storage = Storage::open_in_memory().expect("open memory sqlite");
    for mode in CubeMode::ALL {
        storage.seed_mode(mode).expect("seed mode");
    }

    let fts_alg_hits = storage
        .search_states_fts(None, "R' U2", 15)
        .expect("FTS5 apostrophe query");
    assert!(
        !fts_alg_hits.is_empty(),
        "expected R' U2 hits in preset library"
    );

    let cjk_hits = storage
        .search_states_fts(Some(CubeMode::Cube3x3), "十字", 15)
        .expect("CJK substring query");
    assert!(!cjk_hits.is_empty(), "expected CJK 十字 hits in 3x3");

    let parity_hits = storage
        .search_states_fts(Some(CubeMode::Cube4x4), "OLL", 10)
        .expect("4x4 OLL query");
    let target = parity_hits.first().expect("at least one 4x4 hit");

    let state = AppState::new(storage, AppConfig::default(), config_path);
    assert_eq!(state.borrow().current_mode, CubeMode::Cube3x3);

    jump_to_state_in_app(&state, target.cube_mode, target.state_id)
        .expect("jumping to FTS hit should switch mode and select state");
    assert_eq!(state.borrow().current_mode, target.cube_mode);
    assert_eq!(state.borrow().selected_state_id, Some(target.state_id));

    let _ = fs::remove_dir_all(&tmp_dir);
}
