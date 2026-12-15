use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sumo_app::app_state::{AppState, StateEvent};
use sumo_app::config::{AppConfig, CaseCardScale, XdgPaths};
use sumo_app::gl_loader::create_glow_context;
use sumo_app::svg_cache::{render_svg_to_pixbuf, ByteBudgetLru, SvgTextureCache, MAX_CACHE_BYTES};
use sumo_app::theme::{
    build_accent_css, build_accent_css_with_options, AccentTheme, ThemeMode, BASE_CSS,
    GLASS_V422_CSS,
};
use sumo_app::ui::about_dialog::is_allowed_external_url;
use sumo_app::ui::glass_nav_pill::{
    compute_normalized_initial_velocity, interpolate_lens_rect, LensRect, NAV_SPRING_DAMPING_RATIO,
    NAV_SPRING_MASS, NAV_SPRING_STIFFNESS,
};
use sumo_core::{AppLocale, CubeMode, TimerStartMode, WcaColorId};
use sumo_storage::Storage;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("sumo_app_test_{label}_{pid}_{seq}"))
}

#[test]
fn test_app_config_toml_roundtrip_and_missing_file_defaults() {
    let tmp_dir = unique_temp_dir("config");
    let missing_path = tmp_dir.join("missing/config.toml");

    let defaults = AppConfig::load_or_default(&missing_path);
    assert_eq!(defaults, AppConfig::default());
    assert_eq!(defaults.theme_mode, ThemeMode::Light);
    assert_eq!(defaults.accent_theme, AccentTheme::Cobalt);
    assert_eq!(defaults.locale, AppLocale::ZhCn);
    assert_eq!(defaults.case_card_scale, CaseCardScale::Comfortable);
    assert_eq!(defaults.cube_mode, CubeMode::Cube3x3);
    assert_eq!(defaults.bottom_color, WcaColorId::White);
    assert_eq!(defaults.front_color, WcaColorId::Green);
    assert_eq!(defaults.timer_start_mode, TimerStartMode::Hold);
    assert!(defaults.stage_mask_auto);
    assert!(!defaults.reduce_transparency);

    let custom = AppConfig {
        theme_mode: ThemeMode::Dark,
        accent_theme: AccentTheme::Amber,
        locale: AppLocale::EnUs,
        case_card_scale: CaseCardScale::Large,
        cube_mode: CubeMode::Cube4x4,
        bottom_color: WcaColorId::Yellow,
        front_color: WcaColorId::Blue,
        timer_start_mode: TimerStartMode::Instant,
        stage_mask_auto: false,
        reduce_transparency: true,
        ..AppConfig::default()
    };

    let saved_path = tmp_dir.join("nested/config.toml");
    custom
        .save(&saved_path)
        .expect("saving config should succeed");
    let loaded = AppConfig::load_or_default(&saved_path);
    assert_eq!(loaded, custom);

    let invalid_path = tmp_dir.join("broken.toml");
    fs::write(&invalid_path, "not valid = [toml").expect("write broken toml");
    assert_eq!(
        AppConfig::load_or_default(&invalid_path),
        AppConfig::default()
    );

    let xdg = XdgPaths::resolve();
    assert!(xdg.db_path.ends_with("sumo-cube/sumo.db"));
    assert!(xdg.config_path.ends_with("sumo-cube/config.toml"));
    assert!(xdg.cache_dir.ends_with("sumo-cube"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_accent_css_all_five_palettes_light_and_dark() {
    assert!(!BASE_CSS.trim().is_empty());
    assert!(BASE_CSS.contains(".sumo-card"));
    assert!(BASE_CSS.contains(".sumo-formula-strip"));
    assert!(BASE_CSS.contains(".sumo-pill"));
    assert!(BASE_CSS.contains(".sumo-glass-capsule"));
    assert!(BASE_CSS.contains(".sumo-nav-lens"));
    assert!(BASE_CSS.contains(".sumo-cube3d-hud"));
    assert!(
        !BASE_CSS.contains("backdrop-filter:"),
        "BASE_CSS must remain GTK 4.14-compatible without backdrop-filter properties"
    );
    assert!(GLASS_V422_CSS.contains("backdrop-filter"));
    assert!(GLASS_V422_CSS.contains(".sumo-glass-capsule"));
    assert!(GLASS_V422_CSS.contains(".sumo-sidebar"));
    assert!(GLASS_V422_CSS.contains(".sumo-cube3d-hud"));

    let mut rendered = HashSet::new();
    for accent in AccentTheme::ALL {
        for is_dark in [false, true] {
            let css = build_accent_css(accent, is_dark);
            assert!(css.contains("@define-color sumo_accent"));
            assert!(css.contains("@define-color accent_bg_color"));
            assert!(css.contains("@define-color sumo_bg_canvas"));
            assert!(css.contains("@define-color sumo_glass_bg_top"));
            assert!(css.contains("@define-color sumo_halo_1"));
            assert!(
                rendered.insert(css.clone()),
                "expected distinct CSS for ({accent:?}, is_dark={is_dark})"
            );

            let reduced = build_accent_css_with_options(accent, is_dark, true);
            assert_ne!(
                css, reduced,
                "reduce_transparency should alter surface/glass opacity tokens"
            );
            assert!(rendered.insert(reduced));
        }
    }
    assert_eq!(rendered.len(), 20);
}

#[test]
fn test_glass_nav_pill_spring_math_and_velocity_clamping() {
    const {
        assert!(NAV_SPRING_DAMPING_RATIO >= 0.75 && NAV_SPRING_DAMPING_RATIO <= 0.95);
        assert!(NAV_SPRING_MASS > 0.0);
        assert!(NAV_SPRING_STIFFNESS >= 300.0);
    }

    let from = LensRect {
        x: 10.0,
        width: 80.0,
        height: 32.0,
    };
    let to = LensRect {
        x: 110.0,
        width: 100.0,
        height: 32.0,
    };

    let mid = interpolate_lens_rect(from, to, 0.5);
    assert!((mid.x - 60.0).abs() < 1e-6);
    assert!((mid.width - 90.0).abs() < 1e-6);

    // Slight spring overshoot (progress > 1.0) moves cleanly past target before settling back.
    let over = interpolate_lens_rect(from, to, 1.05);
    assert!(over.x > to.x);
    assert!(over.width > to.width);

    // Negative overshoot clamps width/height safely >= 1.0.
    let extreme = interpolate_lens_rect(from, to, -10.0);
    assert!(extreme.width >= 1.0);
    assert!(extreme.height >= 1.0);

    // Velocity normalization preserves direction and clamps extreme bursts.
    assert!((compute_normalized_initial_velocity(200.0, 100.0) - 2.0).abs() < 1e-6);
    assert!((compute_normalized_initial_velocity(5000.0, 100.0) - 8.0).abs() < 1e-6);
    assert!((compute_normalized_initial_velocity(-5000.0, 100.0) + 8.0).abs() < 1e-6);
    assert_eq!(compute_normalized_initial_velocity(120.0, 0.2), 0.0);
    assert_eq!(compute_normalized_initial_velocity(f64::NAN, 100.0), 0.0);
}

#[test]
fn test_lru_byte_budget_evicts_oldest_entries_strictly_under_cap() {
    assert_eq!(MAX_CACHE_BYTES, 8 * 1024 * 1024);

    let mut lru = ByteBudgetLru::<String, Vec<u8>>::new(1024);

    assert!(lru.insert("k1".to_string(), vec![1; 300], 300));
    assert!(lru.insert("k2".to_string(), vec![2; 300], 300));
    assert!(lru.insert("k3".to_string(), vec![3; 300], 300));
    assert_eq!(lru.current_bytes(), 900);
    assert_eq!(lru.len(), 3);

    // Touch k1 so it becomes the most recently used hot entry; k2 is now oldest.
    assert_eq!(lru.get(&"k1".to_string()).map(Vec::len), Some(300));

    // Insert k4 and k5 (300 bytes each): must evict k2 and k3 while retaining k1.
    assert!(lru.insert("k4".to_string(), vec![4; 300], 300));
    assert!(lru.current_bytes() <= 1024);
    assert!(lru.insert("k5".to_string(), vec![5; 300], 300));
    assert!(lru.current_bytes() <= 1024);
    assert_eq!(lru.current_bytes(), 900);
    assert_eq!(lru.len(), 3);

    assert!(
        lru.peek(&"k2".to_string()).is_none(),
        "oldest k2 must be evicted"
    );
    assert!(
        lru.peek(&"k3".to_string()).is_none(),
        "stale k3 must be evicted"
    );
    assert!(
        lru.peek(&"k1".to_string()).is_some(),
        "hot k1 must remain cached"
    );
    assert!(lru.peek(&"k4".to_string()).is_some());
    assert!(lru.peek(&"k5".to_string()).is_some());

    // Oversized single entry exceeding budget must be rejected without overflowing cap.
    assert!(!lru.insert("huge".to_string(), vec![9; 2048], 2048));
    assert!(lru.current_bytes() <= 1024);
}

#[test]
fn test_svg_loader_handles_corrupted_svg_without_panic() {
    assert!(render_svg_to_pixbuf("", 64, 64).is_none());
    assert!(render_svg_to_pixbuf("<svg><broken", 64, 64).is_none());
    assert!(render_svg_to_pixbuf("not-xml-\0-garbage", 64, 64).is_none());
    assert!(render_svg_to_pixbuf(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\" fill=\"#22C55E\"/></svg>",
        0,
        64,
    )
    .is_none());

    let valid_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><rect width=\"24\" height=\"24\" fill=\"#22C55E\"/></svg>";
    let pixbuf = render_svg_to_pixbuf(valid_svg, 32, 32)
        .expect("valid SVG should rasterize headlessly via PixbufLoader");
    assert_eq!(pixbuf.width(), 32);
    assert_eq!(pixbuf.height(), 32);

    let mut cache = SvgTextureCache::new(MAX_CACHE_BYTES);
    assert!(cache.get_or_render("<svg><broken", 64, 64).is_none());
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.current_bytes(), 0);

    let tex1 = cache
        .get_or_render(valid_svg, 32, 32)
        .expect("valid SVG should cache texture");
    let expected_bytes = 32 * 32 * 4;
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.current_bytes(), expected_bytes);
    let tex2 = cache
        .get_or_render(valid_svg, 32, 32)
        .expect("cache hit should return texture");
    assert_eq!(tex1, tex2);
    assert_eq!(cache.current_bytes(), expected_bytes);

    cache.clear();
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.current_bytes(), 0);
}

#[test]
fn test_external_url_whitelist_allows_only_three_attribution_urls() {
    assert!(is_allowed_external_url(
        "https://github.com/Kidd-ing/CubeBase"
    ));
    assert!(is_allowed_external_url(
        "https://github.com/Kidd-ing/CubeBase/"
    ));
    assert!(is_allowed_external_url(
        "https://github.com/bazingamc/cubebridge"
    ));
    assert!(is_allowed_external_url(
        "https://github.com/bazingamc/cubebridge/"
    ));
    assert!(is_allowed_external_url(
        "https://opensource.org/licenses/MIT"
    ));
    assert!(is_allowed_external_url(
        "https://opensource.org/licenses/MIT/"
    ));

    assert!(!is_allowed_external_url(
        "http://github.com/Kidd-ing/CubeBase"
    ));
    assert!(!is_allowed_external_url(
        "https://github.com/Kidd-ing/CubeBase/issues"
    ));
    assert!(!is_allowed_external_url(
        "https://github.com/Kidd-ing/CubeBase?tab=readme"
    ));
    assert!(!is_allowed_external_url(
        "https://github.com/bazingamc/cubebridge#readme"
    ));
    assert!(!is_allowed_external_url(
        "https://evil.example/https://opensource.org/licenses/MIT"
    ));
    assert!(!is_allowed_external_url("javascript:alert(1)"));
    assert!(!is_allowed_external_url("file:///etc/passwd"));
    assert!(!is_allowed_external_url(""));
}

#[test]
fn test_gl_loader_without_active_context_returns_err_instead_of_panicking() {
    let err = match create_glow_context() {
        Ok(_) => return, // Unexpectedly active context would also be fine, but headless has none.
        Err(msg) => msg,
    };
    assert!(
        !err.is_empty(),
        "missing GL context error should carry diagnostic message"
    );
}

#[test]
fn test_app_state_selection_and_pubsub_are_reentrant_safe() {
    let tmp_dir = unique_temp_dir("app_state");
    let config_path = tmp_dir.join("config.toml");

    let mut storage = Storage::open_in_memory().expect("in-memory sqlite should open");
    storage
        .seed_mode(CubeMode::Cube3x3)
        .expect("3x3 seed should succeed");
    storage
        .seed_mode(CubeMode::Cube2x2)
        .expect("2x2 seed should succeed");

    let state = AppState::new(storage, AppConfig::default(), config_path);
    {
        let inner = state.borrow();
        assert_eq!(inner.current_mode, CubeMode::Cube3x3);
        assert!(inner.selected_module_id.is_some());
        assert!(inner.selected_set_id.is_some());
        assert!(inner.selected_state_id.is_some());
    }

    let seen_events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen_clone = std::rc::Rc::clone(&seen_events);
    let state_clone = state.clone();
    let sub_id = state.subscribe(move |ev| {
        // Verify reading AppState inside a subscriber does not trigger RefCell double-borrow panic.
        let mode = state_clone.borrow().current_mode;
        seen_clone.borrow_mut().push((ev, mode));
    });

    state.set_cube_mode(CubeMode::Cube2x2);
    assert_eq!(state.borrow().current_mode, CubeMode::Cube2x2);
    assert!(state.borrow().selected_module_id.is_some());

    let events = seen_events.borrow().clone();
    assert!(events.contains(&(StateEvent::ModeChanged, CubeMode::Cube2x2)));
    assert!(events.contains(&(StateEvent::SelectionChanged, CubeMode::Cube2x2)));

    state.unsubscribe(sub_id);
    let _ = fs::remove_dir_all(&tmp_dir);
}
