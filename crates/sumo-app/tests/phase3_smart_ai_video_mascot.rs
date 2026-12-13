use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gtk4::glib;
use sumo_app::app_state::{AppState, StateEvent};
use sumo_app::config::{AiSettingsConfig, AppConfig};
use sumo_app::runtime::shared_runtime;
use sumo_app::theme::BASE_CSS;
use sumo_app::ui::ai_report_dialog::{face_color_label, format_phase_stats_label};
use sumo_app::ui::cube2d_net::extract_54_net_cells;
use sumo_app::ui::mascot_overlay::mascot_tooltip;
use sumo_app::ui::settings_view::{
    resolve_settings_gateway_api_key, AiProviderPreset, AI_PROVIDER_PRESETS,
};
use sumo_app::ui::smart_cube_view::{
    primary_bridge_url, GyroServerOps, MoveRecordOutcome, PhoneGyroCoordinator,
    SmartCubeSessionController,
};
use sumo_app::ui::timer_view::{is_solve_ai_analyzable, solve_record_to_analysis_input};
use sumo_app::ui::video_export_dialog::{
    arm_pump_idle, cairo_argb32_to_rgba, format_hud_active_move_badge, format_hud_moves_line,
    format_hud_playback_speed, format_hud_portrait_stats, format_hud_solution_header,
    format_hud_tps_line, hud_locale_copy, render_hud_frame_rgba, rgba_to_cairo_argb32,
    stage_cube_rect, BackpressureExportTarget, PumpStep, VideoExportJob,
};
use sumo_core::analyzer::{
    analyze_solve_detailed, extract_streaming_coaching_preview, format_analysis_report_to_markdown,
    merge_external_llm_into_report, AiApiProtocol, AiThinkingDepth, ExternalLlmMeta,
    PauseThresholdMode, SolveAnalysisInput,
};
use sumo_core::{
    load_world_records, AppLocale, CubeColorPalette, CubeMode, CubeState, FaceColor, Quat,
    SolvePenalty, SolveRecord, SolveSource,
};
use sumo_gl::MaglevSceneState;
use sumo_services::ai_gateway::validate_ai_endpoint_url;
use sumo_services::phone_gyro::{
    GyroProtocol, PhoneGyroBridgeInfo, PhoneGyroError, PhoneGyroPacket,
};
use sumo_services::video_exporter::{
    build_solve_timeline, compute_video_canvas_layout, sample_timeline_frame, VideoAspectMode,
    VideoThemeMode,
};
use sumo_storage::Storage;
use tokio::sync::Notify;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("sumo_phase3_test_{label}_{pid}_{seq}"))
}

#[test]
fn test_app_config_phase3_defaults_and_zero_secret_leak() {
    let cfg = AppConfig::default();
    assert!(!cfg.mascot_enabled);
    assert!(cfg.sound_enabled);
    assert!(!cfg.ai.enabled);
    assert_eq!(cfg.ai.preset_id, "deepseek");
    assert_eq!(cfg.ai.protocol, AiApiProtocol::OpenaiCompat);
    assert_eq!(cfg.ai.base_url, "https://api.deepseek.com/v1");
    assert_eq!(cfg.ai.model, "deepseek-chat");
    assert_eq!(cfg.ai.thinking_depth, AiThinkingDepth::Off);
    assert_eq!(cfg.ai.pause_threshold_mode, PauseThresholdMode::Auto);
    assert_eq!(cfg.ai.custom_pause_threshold_ms, 400);
    assert!(!cfg.ai.allow_insecure_key_fallback);

    let tmp_dir = unique_temp_dir("config_phase3");
    let path = tmp_dir.join("config.toml");

    // Backwards compatibility: existing Phase 2 config.toml loads cleanly with Phase 3 defaults.
    fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let phase2_toml = r#"
theme_mode = "dark"
accent_theme = "teal"
locale = "en-US"
case_card_scale = "large"
cube_mode = "3x3"
bottom_color = "white"
front_color = "green"
timer_start_mode = "hold"
stage_mask_auto = false
"#;
    fs::write(&path, phase2_toml).expect("write phase2 config");
    let migrated = AppConfig::load_or_default(&path);
    assert!(!migrated.mascot_enabled);
    assert!(migrated.sound_enabled);
    assert_eq!(migrated.ai, AiSettingsConfig::default());
    assert!(!migrated.stage_mask_auto);

    let mut modified = migrated;
    modified.ai.enabled = true;
    modified.ai.model = "deepseek-reasoner".to_string();
    modified.sound_enabled = false;
    modified.save(&path).expect("save phase3 config");

    let saved_toml = fs::read_to_string(&path).expect("read saved config.toml");
    let lower = saved_toml.to_ascii_lowercase();
    assert!(!lower.contains("api_key"));
    assert!(!lower.contains("apikey"));
    assert!(!lower.contains("secret"));
    assert!(!lower.contains("sk-"));

    let reloaded = AppConfig::load_or_default(&path);
    assert_eq!(reloaded, modified);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_shared_tokio_runtime_executes_async_task() {
    let rt = shared_runtime();
    let result = rt.block_on(async {
        let handle = tokio::spawn(async { 21usize * 2 });
        handle.await.expect("spawned task should succeed")
    });
    assert_eq!(result, 42);
}

#[test]
fn test_smart_cube_session_state_tracks_moves_wr_and_solve_completion() {
    let mut ctrl = SmartCubeSessionController::new();
    assert!(ctrl.cube_state().is_solved());
    assert!(ctrl.moves().is_empty());

    // 1. Load a bundled World Record preset and verify replay reaches solved state
    let wrs = load_world_records();
    assert!(!wrs.is_empty());
    let wr = &wrs[0];
    let wr_init = ctrl.load_world_record(wr);
    assert!(!wr_init.is_solved());
    assert_eq!(
        ctrl.active_wr().map(|w| w.id.as_str()),
        Some(wr.id.as_str())
    );

    let mut verify_wr_state = wr_init.clone();
    verify_wr_state
        .apply_formula(&wr.solution)
        .expect("WR solution should apply cleanly");
    assert!(verify_wr_state.is_solved());

    // 2. Apply scramble, execute inverse moves with timestamps, detect solve completion
    ctrl.apply_scramble("R U F'").expect("valid scramble");
    assert!(!ctrl.cube_state().is_solved());
    assert!(ctrl.moves().is_empty());
    assert!(ctrl.active_wr().is_none());

    assert!(matches!(
        ctrl.record_move("F", 1_000),
        MoveRecordOutcome::Applied
    ));
    assert!(matches!(
        ctrl.record_move("U'", 1_250),
        MoveRecordOutcome::Applied
    ));
    let outcome = ctrl.record_move("R'", 1_600);
    let MoveRecordOutcome::Solved(completed) = outcome else {
        panic!("expected final move to complete solve, got {outcome:?}");
    };
    assert!(ctrl.cube_state().is_solved());
    assert_eq!(ctrl.moves(), &["F", "U'", "R'"]);
    assert_eq!(ctrl.move_timestamps_ms(), &[0, 250, 600]);
    assert_eq!(completed.duration_ms, 600);
    assert_eq!(completed.scramble, "R U F'");
    assert_eq!(completed.solution, "F U' R'");
    assert_eq!(completed.move_timestamps_ms, vec![0, 250, 600]);

    let record = completed.to_solve_record();
    assert_eq!(record.cube_mode, CubeMode::Cube3x3);
    assert_eq!(record.time_ms, 600);
    assert_eq!(record.penalty, SolvePenalty::Ok);
    assert_eq!(record.source, Some(SolveSource::SmartCube));
    assert_eq!(record.solution.as_deref(), Some("F U' R'"));

    let ai_input = ctrl
        .build_analysis_input("Smart Solve", &AiSettingsConfig::default())
        .expect("analysis input should exist for completed solve");
    assert_eq!(ai_input.total_duration_ms, 600);
    assert_eq!(ai_input.move_timestamps_ms, Some(vec![0, 250, 600]));

    // 3. Reset clears move history, timestamps, scramble, and returns to solved state
    ctrl.reset();
    assert!(ctrl.cube_state().is_solved());
    assert!(ctrl.moves().is_empty());
    assert!(ctrl.move_timestamps_ms().is_empty());
    assert!(ctrl.scramble().is_empty());
    assert!(ctrl.last_completed().is_none());
}

#[test]
fn test_cube2d_net_sticker_grid_mapping() {
    let solved = CubeState::solved(CubeMode::Cube3x3);
    let net = extract_54_net_cells(&solved);
    assert_eq!(net.len(), 6);

    let expected_layout = [
        (FaceColor::U, 1, 0),
        (FaceColor::L, 0, 1),
        (FaceColor::F, 1, 1),
        (FaceColor::R, 2, 1),
        (FaceColor::B, 3, 1),
        (FaceColor::D, 1, 2),
    ];

    let mut total_stickers = 0usize;
    for (grid, (expected_face, exp_col, exp_row)) in net.iter().zip(expected_layout) {
        assert_eq!(grid.face, expected_face);
        assert_eq!(grid.grid_col, exp_col);
        assert_eq!(grid.grid_row, exp_row);
        assert_eq!(grid.stickers, [expected_face; 9]);
        total_stickers += grid.stickers.len();
    }
    assert_eq!(total_stickers, 54);

    // Apply `R` turn and verify F right column now holds D stickers.
    let mut turned = solved;
    turned.apply_move("R").expect("apply R");
    let net_after_r = extract_54_net_cells(&turned);
    let f_face = net_after_r
        .iter()
        .find(|f| f.face == FaceColor::F)
        .expect("F face present");
    assert_eq!(f_face.stickers[2], FaceColor::D);
    assert_eq!(f_face.stickers[5], FaceColor::D);
    assert_eq!(f_face.stickers[8], FaceColor::D);
    assert_eq!(f_face.stickers[0], FaceColor::F);
}

#[test]
fn test_maglev_scene_live_move_replay_and_external_quat() {
    let mut scene = MaglevSceneState::new(CubeMode::Cube3x3);
    let mut scrambled = CubeState::solved(CubeMode::Cube3x3);
    scrambled.apply_formula("R U").expect("apply R U");
    scene.set_cube_state(&scrambled);
    assert!(!scene.cube_state().is_solved());
    assert!(!scene.is_animating());

    // Live moves animate and converge back to idle (0% idle CPU)
    scene.apply_live_move("U'");
    assert!(scene.is_animating());
    scene.apply_live_move("R'");
    while scene.tick(16.0) {}
    assert!(!scene.is_animating());
    assert!(scene.cube_state().is_solved());

    // WR replay starts from scrambled + inspection and solves on playback
    let wr = &load_world_records()[0];
    let mut wr_init = CubeState::solved(CubeMode::Cube3x3);
    wr_init.apply_formula(&wr.scramble).expect("wr scramble");
    wr_init
        .apply_formula(&wr.inspection)
        .expect("wr inspection");
    scene.load_replay(wr_init, &wr.solution);
    assert!(!scene.cube_state().is_solved());
    scene.play();
    while scene.tick(20.0) {}
    assert!(!scene.is_animating());
    assert!(scene.cube_state().is_solved());

    // External camera quaternion cancels camera reset and updates eye without tick loop
    let before_eye = scene.camera_eye();
    scene.set_external_camera_quat(Quat::from_yaw_pitch_roll(0.8, -0.3, 0.2));
    assert!(!scene.is_animating());
    let after_eye = scene.camera_eye();
    assert!((before_eye[0] - after_eye[0]).abs() > 1e-2);
}

#[test]
fn test_wr_replay_to_live_move_resets_session_without_desync() {
    let wr = &load_world_records()[0];
    let mut ctrl = SmartCubeSessionController::new();
    let wr_init = ctrl.load_world_record(wr);
    assert!(!wr_init.is_solved());
    assert_eq!(
        ctrl.active_wr().map(|w| w.id.as_str()),
        Some(wr.id.as_str())
    );
    assert!(!ctrl.scramble().is_empty());

    // Invalid or multi-move input while WR is active is ignored and leaves WR state untouched.
    assert!(matches!(
        ctrl.record_move("R U", 200),
        MoveRecordOutcome::Ignored
    ));
    assert_eq!(
        ctrl.active_wr().map(|w| w.id.as_str()),
        Some(wr.id.as_str())
    );
    assert_eq!(ctrl.cube_state(), &wr_init);

    // Transitioning from WR replay to a single live move clears WR state and scramble cleanly
    // before applying the move on a fresh solved cube (zero desync).
    assert!(matches!(
        ctrl.record_move("R", 500),
        MoveRecordOutcome::Applied
    ));
    assert!(ctrl.active_wr().is_none());
    assert!(ctrl.scramble().is_empty());
    assert_eq!(ctrl.moves(), &["R"]);
    assert_eq!(ctrl.move_timestamps_ms(), &[0]);

    let mut fresh = SmartCubeSessionController::new();
    assert!(matches!(
        fresh.record_move("R", 500),
        MoveRecordOutcome::Applied
    ));
    assert_eq!(ctrl.cube_state(), fresh.cube_state());
}

#[derive(Default)]
struct MockGyroState {
    running: bool,
    start_calls: usize,
    stop_calls: usize,
}

struct MockGyroServer {
    state: Arc<tokio::sync::Mutex<MockGyroState>>,
    pause_start: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl GyroServerOps for MockGyroServer {
    async fn start_server(
        &mut self,
        _tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> Result<PhoneGyroBridgeInfo, PhoneGyroError> {
        if let Some((entered, proceed)) = self.pause_start.take() {
            entered.notify_one();
            proceed.notified().await;
        }
        let mut st = self.state.lock().await;
        st.running = true;
        st.start_calls += 1;
        Ok(PhoneGyroBridgeInfo {
            running: true,
            protocol: GyroProtocol::Http,
            port: 18443,
            urls: vec!["http://127.0.0.1:18443".to_string()],
            adb_command: "adb reverse tcp:18443 tcp:18443".to_string(),
        })
    }

    async fn stop_server(&mut self) -> PhoneGyroBridgeInfo {
        let mut st = self.state.lock().await;
        st.running = false;
        st.stop_calls += 1;
        PhoneGyroBridgeInfo::default()
    }
}

#[test]
fn test_phone_gyro_coordinator_prevents_stale_stop_and_start_races() {
    shared_runtime().block_on(async move {
        // 1. Pre-lock superseded start skips start_server; stale stop never stops a newer start.
        let state = Arc::new(tokio::sync::Mutex::new(MockGyroState::default()));
        let coord = PhoneGyroCoordinator::new(MockGyroServer {
            state: Arc::clone(&state),
            pause_start: None,
        });
        let (tx, _rx) = async_channel::bounded(8);

        let g1_start = coord.next_gen();
        let g2_stop = coord.next_gen();
        let g3_start = coord.next_gen();

        assert!(matches!(
            coord.start_for_gen(g1_start, tx.clone()).await,
            Ok(None)
        ));
        let info = coord
            .start_for_gen(g3_start, tx.clone())
            .await
            .expect("start_for_gen succeeds")
            .expect("latest generation starts");
        assert!(info.running);
        assert!(!coord.stop_for_gen(g2_stop).await);
        {
            let st = state.lock().await;
            assert!(st.running);
            assert_eq!(st.start_calls, 1);
            assert_eq!(st.stop_calls, 0);
        }

        // 2. Start superseded while awaiting start_server stops itself inside the same lock.
        let entered = Arc::new(Notify::new());
        let proceed = Arc::new(Notify::new());
        let state2 = Arc::new(tokio::sync::Mutex::new(MockGyroState::default()));
        let coord2 = PhoneGyroCoordinator::new(MockGyroServer {
            state: Arc::clone(&state2),
            pause_start: Some((Arc::clone(&entered), Arc::clone(&proceed))),
        });

        let g_start = coord2.next_gen();
        let start_handle = {
            let c = coord2.clone();
            let tx2 = tx.clone();
            tokio::spawn(async move { c.start_for_gen(g_start, tx2).await })
        };
        entered.notified().await;

        let g_stop = coord2.next_gen();
        let stop_handle = {
            let c = coord2.clone();
            tokio::spawn(async move { c.stop_for_gen(g_stop).await })
        };
        tokio::task::yield_now().await;
        proceed.notify_one();

        let start_res = start_handle.await.expect("start task joins");
        assert!(matches!(start_res, Ok(None)));
        assert!(stop_handle.await.expect("stop task joins"));
        {
            let st = state2.lock().await;
            assert!(!st.running);
            assert_eq!(st.start_calls, 1);
            assert_eq!(st.stop_calls, 2);
        }

        // 3. Delayed stop queued after a newer start generation cannot kill the newer server.
        let entered3 = Arc::new(Notify::new());
        let proceed3 = Arc::new(Notify::new());
        let state3 = Arc::new(tokio::sync::Mutex::new(MockGyroState::default()));
        let coord3 = PhoneGyroCoordinator::new(MockGyroServer {
            state: Arc::clone(&state3),
            pause_start: Some((Arc::clone(&entered3), Arc::clone(&proceed3))),
        });

        let ga_start = coord3.next_gen();
        let handle_a = {
            let c = coord3.clone();
            let tx3 = tx.clone();
            tokio::spawn(async move { c.start_for_gen(ga_start, tx3).await })
        };
        entered3.notified().await;

        let gb_stop = coord3.next_gen();
        let gc_start = coord3.next_gen();
        let handle_b_stop = {
            let c = coord3.clone();
            tokio::spawn(async move { c.stop_for_gen(gb_stop).await })
        };
        tokio::task::yield_now().await;
        proceed3.notify_one();

        assert!(matches!(handle_a.await.expect("a joins"), Ok(None)));
        assert!(!handle_b_stop.await.expect("stale stop joins"));
        let info_c = coord3
            .start_for_gen(gc_start, tx)
            .await
            .expect("gc start ok")
            .expect("gc start active");
        assert!(info_c.running);
        assert!(!coord3.stop_for_gen(gb_stop).await);
        {
            let st = state3.lock().await;
            assert!(st.running);
            assert_eq!(st.start_calls, 2);
            assert_eq!(st.stop_calls, 1);
        }
    });
}

fn make_simulated_stage_rgba(width: i32, height: i32) -> Vec<u8> {
    let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) as usize) * 4;
            let in_center =
                x > width / 4 && x < (width * 3) / 4 && y > height / 4 && y < (height * 3) / 4;
            if in_center {
                // Bright orange/cyan cube-like block
                buf[idx] = if x < width / 2 { 249 } else { 34 };
                buf[idx + 1] = if y < height / 2 { 115 } else { 197 };
                buf[idx + 2] = if x < width / 2 { 22 } else { 94 };
                buf[idx + 3] = 255;
            } else {
                // Translucent rim test pixel
                buf[idx] = 28;
                buf[idx + 1] = 42;
                buf[idx + 2] = 74;
                buf[idx + 3] = 180;
            }
        }
    }
    buf
}

fn count_distinct_sampled_colors(rgba: &[u8]) -> usize {
    use std::collections::HashSet;
    let mut colors = HashSet::new();
    let (pixels, _) = rgba.as_chunks::<4>();
    for px in pixels.iter().step_by(19) {
        colors.insert(*px);
    }
    colors.len()
}

fn region_has_color(
    rgba: &[u8],
    img_w: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    target: [u8; 3],
) -> bool {
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * img_w + x) as usize) * 4;
            if rgba[idx] == target[0] && rgba[idx + 1] == target[1] && rgba[idx + 2] == target[2] {
                return true;
            }
        }
    }
    false
}

#[test]
fn test_render_hud_frame_rgba_landscape_and_portrait_dimensions_and_content() {
    // 1. Exact RGBA8 <-> Cairo ARGB32 conversion including zero-alpha and semi-transparent pixels
    let sample_rgba = vec![
        0, 0, 0, 0, // alpha == 0 must not divide by zero
        255, 128, 64, 255, // opaque
        200, 100, 50, 128, // semi-transparent
    ];
    let argb = rgba_to_cairo_argb32(&sample_rgba);
    assert_eq!(argb.len(), sample_rgba.len());
    let roundtrip = cairo_argb32_to_rgba(&argb);
    assert_eq!(&roundtrip[0..4], &[0, 0, 0, 0]);
    assert_eq!(&roundtrip[4..8], &[255, 128, 64, 255]);
    assert!((i16::from(roundtrip[8]) - 200).abs() <= 2);
    assert!((i16::from(roundtrip[9]) - 100).abs() <= 2);
    assert!((i16::from(roundtrip[10]) - 50).abs() <= 2);
    assert_eq!(roundtrip[11], 128);

    // 2. Long solution tokens forcing multi-line wrapping
    let long_solution =
        "R U R' U' R' F R2 U' R' U' R U R' F' U2 R U' R' U' R U R D R' U' R D' R' U2 R' U";
    let job = VideoExportJob {
        title: "3×3 世界纪录复盘 · 3.47s".to_string(),
        subtitle: "WCA Asian Championship · Yusheng Du".to_string(),
        date_label: "2018-11-24".to_string(),
        scramble: "F U2 L2 B2 F' U L2 U R2 D2 L' B L2 B' R2 U2".to_string(),
        inspection: Some("x2 y'".to_string()),
        solution: long_solution.to_string(),
        solve_duration_ms: 3470,
        palette: CubeColorPalette::canonical(),
    };
    let timeline = build_solve_timeline(&job.solution, job.solve_duration_ms, 0.5);
    assert!(timeline.moves.len() >= 25);
    let mid_ms = timeline.segments[6].start_ms
        + (timeline.segments[6].end_ms - timeline.segments[6].start_ms) * 0.45;
    let sample = sample_timeline_frame(&timeline, mid_ms);
    assert_eq!(sample.active_move_index, Some(6));

    let stage_rgba = make_simulated_stage_rgba(240, 240);

    // 3. Landscape 16:9 Dark HUD frame
    let land_layout = compute_video_canvas_layout(VideoAspectMode::Landscape);
    let land_rgba = render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        0.5,
        AppLocale::ZhCn,
        Some((&stage_rgba, 240, 240)),
    )
    .expect("landscape HUD frame renders");
    assert_eq!(land_rgba.len(), 1280 * 720 * 4);
    assert!(land_rgba.iter().any(|&b| b != 0));
    assert!(count_distinct_sampled_colors(&land_rgba) > 20);
    // Dark canvas border pixel (#0B1120)
    assert_eq!(
        &land_rgba[4 * (4 * 1280 + 4)..4 * (4 * 1280 + 4) + 4],
        &[11, 17, 32, 255]
    );
    // Stage region contains simulated 3D cube sticker color (249, 115, 22)
    assert!(region_has_color(
        &land_rgba,
        1280,
        land_layout.stage_box.x,
        land_layout.stage_box.y,
        land_layout.stage_box.x + land_layout.stage_box.width / 2,
        land_layout.stage_box.y + land_layout.stage_box.height,
        [249, 115, 22],
    ));
    // Caption region contains active move pill highlight (#2563EB = 37, 99, 235)
    assert!(region_has_color(
        &land_rgba,
        1280,
        land_layout.caption_box.x,
        land_layout.caption_box.y,
        land_layout.caption_box.x + land_layout.caption_box.width,
        land_layout.caption_box.y + land_layout.caption_box.height,
        [37, 99, 235],
    ));

    // 4. Portrait 9:16 Light HUD frame
    let port_layout = compute_video_canvas_layout(VideoAspectMode::Portrait);
    let port_rgba = render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &port_layout,
        VideoAspectMode::Portrait,
        VideoThemeMode::Light,
        0.5,
        AppLocale::ZhCn,
        Some((&stage_rgba, 240, 240)),
    )
    .expect("portrait HUD frame renders");
    assert_eq!(port_rgba.len(), 720 * 1280 * 4);
    assert!(port_rgba.iter().any(|&b| b != 0));
    assert!(count_distinct_sampled_colors(&port_rgba) > 20);
    // Light canvas border pixel (#F4F6F9)
    assert_eq!(
        &port_rgba[4 * (4 * 720 + 4)..4 * (4 * 720 + 4) + 4],
        &[244, 246, 249, 255]
    );
    // Stage region contains simulated 3D cube sticker color (34, 197, 94)
    assert!(region_has_color(
        &port_rgba,
        720,
        port_layout.stage_box.x,
        port_layout.stage_box.y,
        port_layout.stage_box.x + port_layout.stage_box.width,
        port_layout.stage_box.y + port_layout.stage_box.height,
        [34, 197, 94],
    ));

    // 5. Graceful fallback when GL stage_rgba is None
    let fallback_rgba = render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        1.0,
        AppLocale::ZhCn,
        None,
    )
    .expect("fallback HUD frame without stage_rgba renders");
    assert_eq!(fallback_rgba.len(), 1280 * 720 * 4);
    assert!(count_distinct_sampled_colors(&fallback_rgba) > 12);

    // 6. Stage rect bounds, empty fields, 90-move overflow truncation, and invalid inputs
    for aspect in [VideoAspectMode::Landscape, VideoAspectMode::Portrait] {
        let lay = compute_video_canvas_layout(aspect);
        let cr = stage_cube_rect(&lay, aspect);
        assert!(cr.width > 0 && cr.height > 0);
        assert!(cr.x >= lay.stage_box.x && cr.y >= lay.stage_box.y);
        assert!(cr.x + cr.width <= lay.stage_box.x + lay.stage_box.width);
        assert!(cr.y + cr.height <= lay.stage_box.y + lay.stage_box.height);
    }

    let empty_job = VideoExportJob {
        title: String::new(),
        subtitle: String::new(),
        date_label: String::new(),
        scramble: String::new(),
        inspection: None,
        solution: String::new(),
        solve_duration_ms: 0,
        palette: CubeColorPalette::canonical(),
    };
    let empty_tl = build_solve_timeline(&empty_job.solution, 0, 1.0);
    let empty_sample = sample_timeline_frame(&empty_tl, 0.0);
    let empty_rgba = render_hud_frame_rgba(
        &empty_job,
        &empty_sample,
        &empty_tl.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Light,
        1.0,
        AppLocale::ZhCn,
        None,
    )
    .expect("empty job HUD frame renders");
    assert_eq!(empty_rgba.len(), 1280 * 720 * 4);

    let ninety_tokens: Vec<String> = (0..90)
        .map(|i| ["R", "U'", "F2", "L'"][i % 4].to_string())
        .collect();
    let wrapped_rgba = render_hud_frame_rgba(
        &job,
        &sample,
        &ninety_tokens,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        1.0,
        AppLocale::ZhCn,
        None,
    )
    .expect("90-move overflowing solution renders cleanly");
    assert_eq!(wrapped_rgba.len(), 1280 * 720 * 4);

    assert!(render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        1.0,
        AppLocale::ZhCn,
        Some((&[1, 2, 3, 4], 10, 10)),
    )
    .is_err());

    assert!(render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        1.0,
        AppLocale::ZhCn,
        Some((&[], 0, 10)),
    )
    .is_err());

    // 7. MaglevSceneState::set_export_frame_pose sets deterministic partial turn + 3D arrow
    let mut export_scene = MaglevSceneState::new(CubeMode::Cube3x3);
    let mut base_cube = CubeState::solved(CubeMode::Cube3x3);
    base_cube.apply_formula("R U").expect("apply R U");
    export_scene.set_export_frame_pose(&base_cube, Some("R'"), 0.45);
    assert!(export_scene.is_animating());
    let active_batches = export_scene.build_draw_batches();
    assert_eq!(active_batches.opaque_arrows.len(), 1);
    for inst in &active_batches.opaque_cubies {
        assert!(inst.model.0.iter().all(|v| v.is_finite()));
    }

    export_scene.set_export_frame_pose(&base_cube, Some("U"), f32::NAN);
    assert!(export_scene.is_animating());
    let nan_safe_batches = export_scene.build_draw_batches();
    for inst in &nan_safe_batches.opaque_cubies {
        assert!(inst.model.0.iter().all(|v| v.is_finite()));
    }

    export_scene.set_export_frame_pose(&base_cube, None, 0.0);
    assert!(!export_scene.is_animating());
    assert!(export_scene.build_draw_batches().opaque_arrows.is_empty());
}

#[test]
fn test_ai_provider_presets_valid_urls_and_defaults() {
    let presets: &[AiProviderPreset] = AI_PROVIDER_PRESETS;
    assert_eq!(presets.len(), 4);

    let ids: HashSet<&str> = presets.iter().map(|p| p.id).collect();
    for expected_id in ["deepseek", "openai", "anthropic", "ollama"] {
        assert!(ids.contains(expected_id), "missing preset {expected_id}");
    }

    for preset in presets {
        assert!(!preset.label_zh.trim().is_empty());
        assert!(!preset.label_en.trim().is_empty());
        assert!(!preset.default_model.trim().is_empty());
        let normalized = validate_ai_endpoint_url(preset.base_url)
            .unwrap_or_else(|e| panic!("preset {} URL should be valid: {e}", preset.id));
        assert_eq!(normalized, preset.base_url);
    }

    let deepseek = presets
        .iter()
        .find(|p| p.id == "deepseek")
        .expect("deepseek preset");
    let anthropic = presets
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("anthropic preset");
    let ollama = presets
        .iter()
        .find(|p| p.id == "ollama")
        .expect("ollama preset");

    assert_eq!(deepseek.protocol, AiApiProtocol::OpenaiCompat);
    assert_eq!(anthropic.protocol, AiApiProtocol::Anthropic);
    assert_eq!(ollama.protocol, AiApiProtocol::Ollama);

    let defaults = AiSettingsConfig::default();
    assert!(!defaults.enabled);
    assert!(!defaults.allow_insecure_key_fallback);
    assert_eq!(defaults.preset_id, deepseek.id);
    assert_eq!(defaults.protocol, deepseek.protocol);
    assert_eq!(defaults.base_url, deepseek.base_url);
    assert_eq!(defaults.model, deepseek.default_model);
}

#[test]
fn test_ai_streaming_preview_and_merge_report_pipeline() {
    let wr = &load_world_records()[0];
    let input = SolveAnalysisInput {
        title: wr.title.clone(),
        scramble: wr.scramble.clone(),
        inspection: (!wr.inspection.trim().is_empty()).then(|| wr.inspection.clone()),
        solution: wr.solution.clone(),
        total_duration_ms: wr.time_ms,
        move_timestamps_ms: None,
        pause_threshold_mode: PauseThresholdMode::Auto,
        custom_pause_threshold_ms: Some(400),
    };

    let local_report = analyze_solve_detailed(&input);
    assert!(local_report.solved);
    assert!(local_report.total_moves >= 15);
    assert_eq!(local_report.l1.phases.len(), 4);
    assert!(!local_report.llm_meta.used_external_llm);

    // Simulate incremental streaming JSON fragments arriving via SSE.
    let mut stream_acc = String::new();
    stream_acc.push_str(r#"{"l1Insight":"十字衔接顺畅，F2L 第二组前有明显停顿"#);
    let preview_1 = extract_streaming_coaching_preview(&stream_acc);
    assert_eq!(
        preview_1.l1.as_deref(),
        Some("十字衔接顺畅，F2L 第二组前有明显停顿")
    );
    assert_eq!(preview_1.l2, None);
    assert_eq!(preview_1.l3, None);

    stream_acc.push_str(r#"","l2Insight":"净手速稳定，无明显回退失误"#);
    let preview_2 = extract_streaming_coaching_preview(&stream_acc);
    assert_eq!(
        preview_2.l1.as_deref(),
        Some("十字衔接顺畅，F2L 第二组前有明显停顿")
    );
    assert_eq!(preview_2.l2.as_deref(), Some("净手速稳定，无明显回退失误"));
    assert_eq!(preview_2.l3, None);

    stream_acc.push_str(
        r#"","l3Summary":"优先强化 F2L 后槽预判以压低停顿占比。","alternativeSolution":{"phaseLabel":"F2L 2","originalMoves":"U R U' R'","suggestedMoves":"R U' R'","explanation":"省去前置调整"},"optimizationTips":[{"phase":"f2l","title":"减少盲目 U 转","detail":"在上一组入槽最后两步观察下一组。","impact":"high"}],"targetedDrills":[{"title":"慢转零停顿训练","targetModule":"F2L","reason":"F2L 占比最高","goal":"停顿占比降至 15% 以下"}]}"#,
    );
    let preview_3 = extract_streaming_coaching_preview(&stream_acc);
    assert_eq!(
        preview_3.l3.as_deref(),
        Some("优先强化 F2L 后槽预判以压低停顿占比。")
    );

    let merged = merge_external_llm_into_report(
        &local_report,
        &stream_acc,
        ExternalLlmMeta {
            protocol: AiApiProtocol::OpenaiCompat,
            model: "deepseek-chat".to_string(),
            latency_ms: 820,
            thinking_depth: Some(AiThinkingDepth::Medium),
            reasoning_content: Some("先核对 L1 阶段占比，再评估 L2 失误次数".to_string()),
        },
    );

    // Deterministic numeric telemetry MUST NOT be altered by LLM output.
    assert_eq!(merged.total_duration_ms, local_report.total_duration_ms);
    assert_eq!(merged.total_moves, local_report.total_moves);
    assert_eq!(merged.solved, local_report.solved);
    assert_eq!(
        merged.l1.effective_pause_threshold_ms,
        local_report.l1.effective_pause_threshold_ms
    );
    assert_eq!(merged.l1.total_pause_ms, local_report.l1.total_pause_ms);
    assert_eq!(merged.l1.pause_count, local_report.l1.pause_count);
    assert_eq!(merged.l1.longest_pause_ms, local_report.l1.longest_pause_ms);
    assert_eq!(
        merged.l1.pause_share_percent,
        local_report.l1.pause_share_percent
    );
    assert_eq!(merged.l1.phases.len(), local_report.l1.phases.len());
    for (m_ph, l_ph) in merged.l1.phases.iter().zip(local_report.l1.phases.iter()) {
        assert_eq!(m_ph.id, l_ph.id);
        assert_eq!(m_ph.move_count, l_ph.move_count);
        assert_eq!(m_ph.duration_ms, l_ph.duration_ms);
        assert_eq!(m_ph.pause_ms, l_ph.pause_ms);
        assert_eq!(m_ph.share_percent, l_ph.share_percent);
        assert_eq!(m_ph.tps, l_ph.tps);
    }

    assert_eq!(merged.l2.fluency_score, local_report.l2.fluency_score);
    assert_eq!(merged.l2.overall_tps, local_report.l2.overall_tps);
    assert_eq!(merged.l2.execution_tps, local_report.l2.execution_tps);
    assert_eq!(merged.l2.rotation_count, local_report.l2.rotation_count);
    assert_eq!(merged.l2.backtrack_count, local_report.l2.backtrack_count);
    assert_eq!(
        merged.l2.unmerged_same_face_count,
        local_report.l2.unmerged_same_face_count
    );
    assert_eq!(
        merged.l2.excessive_auf_count,
        local_report.l2.excessive_auf_count
    );
    assert_eq!(
        merged.l2.total_error_count,
        local_report.l2.total_error_count
    );

    assert!(merged.llm_meta.used_external_llm);
    assert_eq!(merged.llm_meta.model.as_deref(), Some("deepseek-chat"));
    assert_eq!(
        merged.l1.llm_insight.as_deref(),
        Some("十字衔接顺畅，F2L 第二组前有明显停顿")
    );
    assert_eq!(
        merged.l2.llm_insight.as_deref(),
        Some("净手速稳定，无明显回退失误")
    );
    assert_eq!(merged.l3.summary, "优先强化 F2L 后槽预判以压低停顿占比。");
    assert!(merged.l3.alternative_solution.is_some());

    let markdown = format_analysis_report_to_markdown(&merged);
    assert!(markdown.contains("# 素魔 AI 复原复盘报告（L1–L3）"));
    assert!(markdown.contains("优先强化 F2L 后槽预判以压低停顿占比。"));
    assert!(markdown.contains("deepseek-chat"));
    assert!(markdown.contains("十字衔接顺畅，F2L 第二组前有明显停顿"));
}

#[test]
fn test_mascot_default_disabled_and_toggles_cleanly() {
    let default_cfg = AppConfig::default();
    assert!(!default_cfg.mascot_enabled);
    assert!(BASE_CSS.contains(".sumo-mascot-fab"));
    assert!(BASE_CSS.contains(".sumo-mascot-popover"));
    assert!(!mascot_tooltip(AppLocale::ZhCn).trim().is_empty());
    assert!(!mascot_tooltip(AppLocale::EnUs).trim().is_empty());

    let tmp_dir = unique_temp_dir("mascot_toggle");
    let config_path = tmp_dir.join("config.toml");
    let storage = Storage::open_in_memory().expect("open in-memory storage");
    let state = AppState::new(storage, AppConfig::default(), config_path.clone());
    assert!(!state.config().mascot_enabled);

    let events = Rc::new(RefCell::new(Vec::new()));
    let events_ref = Rc::clone(&events);
    let sub_id = state.subscribe(move |ev| {
        events_ref.borrow_mut().push(ev);
    });

    // Enable mascot -> persists & notifies StateEvent::ConfigChanged
    state.set_mascot_enabled(true);
    assert!(state.config().mascot_enabled);
    assert_eq!(events.borrow().as_slice(), &[StateEvent::ConfigChanged]);
    assert!(AppConfig::load_or_default(&config_path).mascot_enabled);

    // Idempotent toggle emits no duplicate notification
    state.set_mascot_enabled(true);
    assert_eq!(events.borrow().len(), 1);

    // Disable mascot -> persists & notifies StateEvent::ConfigChanged
    state.set_mascot_enabled(false);
    assert!(!state.config().mascot_enabled);
    assert_eq!(
        events.borrow().as_slice(),
        &[StateEvent::ConfigChanged, StateEvent::ConfigChanged]
    );
    assert!(!AppConfig::load_or_default(&config_path).mascot_enabled);

    state.unsubscribe(sub_id);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_solve_record_to_analysis_input_filters_mode_and_preserves_fields() {
    let ai_cfg = AiSettingsConfig {
        pause_threshold_mode: PauseThresholdMode::Manual,
        custom_pause_threshold_ms: 550,
        ..AiSettingsConfig::default()
    };

    // 1. 3x3 solve with BOTH scramble and solution qualifies.
    let rec_3x3_full = SolveRecord {
        id: Some(7),
        cube_mode: CubeMode::Cube3x3,
        time_ms: 11_420,
        penalty: SolvePenalty::Ok,
        scramble: "R U R' U'".to_string(),
        solution: Some("U R U' R'".to_string()),
        source: Some(SolveSource::SmartCube),
        created_at: "2026-12-13T12:00:00Z".to_string(),
    };
    assert!(is_solve_ai_analyzable(&rec_3x3_full));
    let input = solve_record_to_analysis_input(&rec_3x3_full, 12, &ai_cfg)
        .expect("3x3 solve with both scramble and solution should build AI input");
    assert_eq!(input.title, "#12 · 11.42");
    assert_eq!(input.scramble, "R U R' U'");
    assert_eq!(input.solution, "U R U' R'");
    assert_eq!(input.total_duration_ms, 11_420);
    assert_eq!(input.pause_threshold_mode, PauseThresholdMode::Manual);
    assert_eq!(input.custom_pause_threshold_ms, Some(550));

    // 2. Manual 3x3 timer solve with scramble present and solution == None MUST return None.
    let rec_manual_no_solution = SolveRecord {
        id: Some(8),
        cube_mode: CubeMode::Cube3x3,
        time_ms: 10_250,
        penalty: SolvePenalty::Ok,
        scramble: "F R U R' U' F'".to_string(),
        solution: None,
        source: Some(SolveSource::Manual),
        created_at: "2026-12-13T12:01:00Z".to_string(),
    };
    assert!(!is_solve_ai_analyzable(&rec_manual_no_solution));
    assert!(solve_record_to_analysis_input(&rec_manual_no_solution, 13, &ai_cfg).is_none());

    // 3. Whitespace-only solution also returns None.
    let rec_blank_solution = SolveRecord {
        solution: Some("   ".to_string()),
        ..rec_manual_no_solution.clone()
    };
    assert!(!is_solve_ai_analyzable(&rec_blank_solution));
    assert!(solve_record_to_analysis_input(&rec_blank_solution, 14, &ai_cfg).is_none());

    // 4. Missing/whitespace scramble with solution returns None.
    let rec_blank_scramble = SolveRecord {
        scramble: "   ".to_string(),
        solution: Some("R U R' U'".to_string()),
        ..rec_3x3_full.clone()
    };
    assert!(!is_solve_ai_analyzable(&rec_blank_scramble));
    assert!(solve_record_to_analysis_input(&rec_blank_scramble, 15, &ai_cfg).is_none());

    // 5. Non-3x3 mode with both scramble and solution returns None.
    let rec_2x2 = SolveRecord {
        cube_mode: CubeMode::Cube2x2,
        ..rec_3x3_full
    };
    assert!(!is_solve_ai_analyzable(&rec_2x2));
    assert!(solve_record_to_analysis_input(&rec_2x2, 16, &ai_cfg).is_none());
}

#[test]
fn test_ai_report_face_color_labels_match_canonical_orientation() {
    let expected = [
        (FaceColor::U, "黄面 (U)", "Yellow (U)"),
        (FaceColor::D, "白面 (D)", "White (D)"),
        (FaceColor::F, "绿面 (F)", "Green (F)"),
        (FaceColor::B, "蓝面 (B)", "Blue (B)"),
        (FaceColor::R, "橙面 (R)", "Orange (R)"),
        (FaceColor::L, "红面 (L)", "Red (L)"),
    ];

    for (face, zh, en) in expected {
        assert_eq!(face_color_label(face, AppLocale::ZhCn), zh);
        assert_eq!(face_color_label(face, AppLocale::EnUs), en);
    }
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3000}'..='\u{303F}').contains(&c))
}

#[test]
fn test_video_export_hud_localization_english_and_rendering() {
    let en_copy = hud_locale_copy(AppLocale::EnUs);
    let en_strings = vec![
        en_copy.watermark.to_string(),
        en_copy.live_timer_heading.to_string(),
        en_copy.gl_fallback_title.to_string(),
        en_copy.gl_fallback_subtitle.to_string(),
        en_copy.scramble_heading.to_string(),
        en_copy.empty_scramble.to_string(),
        en_copy.solution_heading.to_string(),
        en_copy.empty_solution.to_string(),
        format_hud_playback_speed(0.5, AppLocale::EnUs),
        format_hud_moves_line(12, 42, AppLocale::EnUs),
        format_hud_tps_line("8.40", AppLocale::EnUs),
        format_hud_active_move_badge("R'", AppLocale::EnUs),
        format_hud_portrait_stats(12, 42, "8.40", Some("R'"), AppLocale::EnUs),
        format_hud_solution_header(Some("x2 y'"), AppLocale::EnUs),
        format_hud_solution_header(None, AppLocale::EnUs),
    ];
    for s in &en_strings {
        assert!(!contains_cjk(s), "unexpected CJK in EnUs HUD string: {s}");
    }
    assert_eq!(en_strings[8], "Playback 0.5x");
    assert_eq!(en_strings[9], "Moves  12 / 42");
    assert_eq!(en_strings[10], "Speed  8.40 TPS");
    assert_eq!(en_strings[11], "Current: R'");
    assert_eq!(
        en_strings[12],
        "Moves 12/42   ·   8.40 TPS   ·   Current R'"
    );
    assert_eq!(en_strings[13], "Solution (Inspection: x2 y')");

    let job = VideoExportJob {
        title: "3x3 World Record Replay".to_string(),
        subtitle: "WCA Championship".to_string(),
        date_label: "2026-12-13".to_string(),
        scramble: "R U F' L2 D'".to_string(),
        inspection: Some("x2".to_string()),
        solution: "D L2 F U' R'".to_string(),
        solve_duration_ms: 2100,
        palette: CubeColorPalette::canonical(),
    };
    let timeline = build_solve_timeline(&job.solution, job.solve_duration_ms, 1.0);
    let sample = sample_timeline_frame(
        &timeline,
        (timeline.segments[1].start_ms + timeline.segments[1].end_ms) * 0.5,
    );
    let stage_rgba = make_simulated_stage_rgba(160, 160);

    let land_layout = compute_video_canvas_layout(VideoAspectMode::Landscape);
    let en_land = render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &land_layout,
        VideoAspectMode::Landscape,
        VideoThemeMode::Dark,
        1.0,
        AppLocale::EnUs,
        Some((&stage_rgba, 160, 160)),
    )
    .expect("EnUs landscape HUD renders");
    assert_eq!(en_land.len(), 1280 * 720 * 4);
    assert!(count_distinct_sampled_colors(&en_land) > 20);

    let port_layout = compute_video_canvas_layout(VideoAspectMode::Portrait);
    let en_port = render_hud_frame_rgba(
        &job,
        &sample,
        &timeline.moves,
        &port_layout,
        VideoAspectMode::Portrait,
        VideoThemeMode::Light,
        0.5,
        AppLocale::EnUs,
        None,
    )
    .expect("EnUs portrait fallback HUD renders");
    assert_eq!(en_port.len(), 720 * 1280 * 4);
    assert!(count_distinct_sampled_colors(&en_port) > 12);
}

#[test]
fn test_ai_report_moves_label_localized_for_english() {
    let report = analyze_solve_detailed(&SolveAnalysisInput {
        title: "English Phase Check".to_string(),
        scramble: "R U R' U'".to_string(),
        inspection: None,
        solution: "U R U' R'".to_string(),
        total_duration_ms: 1400,
        move_timestamps_ms: None,
        pause_threshold_mode: PauseThresholdMode::Auto,
        custom_pause_threshold_ms: None,
    });
    let phase = report.l1.phases.first().expect("at least one phase");
    let en_stats = format_phase_stats_label(phase, AppLocale::EnUs);
    assert!(
        en_stats.contains("moves") && !contains_cjk(&en_stats),
        "unexpected English phase stats label: {en_stats}"
    );
    let zh_stats = format_phase_stats_label(phase, AppLocale::ZhCn);
    assert!(
        zh_stats.contains('步'),
        "expected Chinese phase stats label to contain '步': {zh_stats}"
    );
}

#[test]
fn test_primary_bridge_url_selects_first_non_empty_interface() {
    assert_eq!(primary_bridge_url(&[]), None);
    assert_eq!(
        primary_bridge_url(&["".to_string(), "   ".to_string()]),
        None
    );

    let multi_iface = vec![
        "https://192.168.1.42:18443".to_string(),
        "https://10.0.0.5:18443".to_string(),
        "https://172.17.0.1:18443".to_string(),
    ];
    let copied = primary_bridge_url(&multi_iface).expect("primary URL present");
    assert_eq!(copied, "https://192.168.1.42:18443");
    assert!(!copied.contains('\n'));

    let with_leading_blank = vec![
        "   ".to_string(),
        " https://192.168.50.9:18443 ".to_string(),
        "https://172.18.0.1:18443".to_string(),
    ];
    assert_eq!(
        primary_bridge_url(&with_leading_blank),
        Some("https://192.168.50.9:18443")
    );
}

#[test]
fn test_resolve_settings_gateway_api_key_surfaces_secret_errors() {
    use sumo_services::ai_gateway::AiGatewayError;
    use sumo_services::secrets::SecretStore;

    let tmp_dir = unique_temp_dir("settings_secret_err");
    fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let corrupt_path = tmp_dir.join("ai-key.secret");
    // Invalid UTF-8 bytes force SecretError::InvalidData when allow_insecure == true.
    fs::write(&corrupt_path, [0xff_u8, 0xfe_u8, 0xfd_u8]).expect("write corrupt secret file");
    let store = SecretStore::new_local_only(corrupt_path.clone());

    shared_runtime().block_on(async {
        let inline = resolve_settings_gateway_api_key(
            "  sk-inline-test  ",
            &store,
            true,
            AiApiProtocol::OpenaiCompat,
        )
        .await
        .expect("inline key wins");
        assert_eq!(inline, "sk-inline-test");

        let err = resolve_settings_gateway_api_key("", &store, true, AiApiProtocol::OpenaiCompat)
            .await
            .expect_err("corrupt secret store must surface SecretError for remote protocol");
        match err {
            AiGatewayError::MissingApiKey(msg) => {
                assert!(
                    msg.contains("本地降级密钥文件格式无效"),
                    "expected SecretError text, got: {msg}"
                );
            }
            other => panic!("expected MissingApiKey wrapping SecretError, got {other:?}"),
        }

        let ollama = resolve_settings_gateway_api_key("", &store, true, AiApiProtocol::Ollama)
            .await
            .expect("Ollama ignores secret store read error");
        assert!(ollama.is_empty());

        let missing_store = SecretStore::new_local_only(tmp_dir.join("missing.secret"));
        let none_remote =
            resolve_settings_gateway_api_key("", &missing_store, true, AiApiProtocol::Anthropic)
                .await
                .expect("Ok(None) maps cleanly to empty string");
        assert!(none_remote.is_empty());
    });

    let _ = fs::remove_dir_all(&tmp_dir);
}

struct MockBackpressureTarget {
    frame_tx: async_channel::Sender<Vec<u8>>,
    idle_source: RefCell<Option<glib::SourceId>>,
    frame_idx: Cell<usize>,
    total_frames: usize,
    tick_count: Cell<usize>,
    resume_count: Cell<usize>,
    cancelled: Cell<bool>,
    finished: Cell<bool>,
    export_gen: Cell<u64>,
    main_loop: glib::MainLoop,
}

impl BackpressureExportTarget for MockBackpressureTarget {
    fn can_arm_idle(self: &Rc<Self>, export_gen: u64) -> bool {
        !self.cancelled.get()
            && self.export_gen.get() == export_gen
            && self.idle_source.borrow().is_none()
    }

    fn set_idle_source(self: &Rc<Self>, source: Option<glib::SourceId>, export_gen: u64) {
        if !self.cancelled.get() && self.export_gen.get() == export_gen {
            *self.idle_source.borrow_mut() = source;
        } else if let Some(src) = source {
            src.remove();
        }
    }

    fn step_pump(self: &Rc<Self>, export_gen: u64) -> PumpStep {
        if self.cancelled.get() || self.export_gen.get() != export_gen {
            *self.idle_source.borrow_mut() = None;
            return PumpStep::Done;
        }
        self.tick_count.set(self.tick_count.get() + 1);
        let idx = self.frame_idx.get();
        if idx >= self.total_frames {
            *self.idle_source.borrow_mut() = None;
            self.finished.set(true);
            return PumpStep::Done;
        }
        self.frame_idx.set(idx + 1);
        let frame = vec![idx as u8; 4];
        match self.frame_tx.try_send(frame) {
            Ok(()) => PumpStep::Continue,
            Err(async_channel::TrySendError::Full(returned)) => {
                *self.idle_source.borrow_mut() = None;
                PumpStep::WaitBackpressure {
                    frame: returned,
                    frame_tx: self.frame_tx.clone(),
                }
            }
            Err(async_channel::TrySendError::Closed(_)) => {
                *self.idle_source.borrow_mut() = None;
                self.finished.set(true);
                PumpStep::Done
            }
        }
    }

    fn finish_backpressure(self: &Rc<Self>, send_ok: bool, export_gen: u64) {
        if self.cancelled.get() || self.export_gen.get() != export_gen {
            return;
        }
        self.resume_count.set(self.resume_count.get() + 1);
        if send_ok && self.frame_idx.get() < self.total_frames {
            arm_pump_idle(self, export_gen);
        } else {
            self.finished.set(true);
        }
    }
}

#[test]
fn test_video_export_idle_backpressure_pauses_and_handles_cancellation() {
    let main_ctx = glib::MainContext::default();
    main_ctx
        .with_thread_default(|| {
            // 1. Backpressure pauses idle loop (zero busy-spin) and resumes cleanly when drained.
            let main_loop1 = glib::MainLoop::new(None, false);
            let (tx1, rx1) = async_channel::bounded::<Vec<u8>>(1);
            let target1 = Rc::new(MockBackpressureTarget {
                frame_tx: tx1,
                idle_source: RefCell::new(None),
                frame_idx: Cell::new(0),
                total_frames: 4,
                tick_count: Cell::new(0),
                resume_count: Cell::new(0),
                cancelled: Cell::new(false),
                finished: Cell::new(false),
                export_gen: Cell::new(1),
                main_loop: main_loop1.clone(),
            });

            arm_pump_idle(&target1, 1);

            let received = Rc::new(RefCell::new(Vec::new()));
            let rec_clone = Rc::clone(&received);
            let target1_w = Rc::downgrade(&target1);
            glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
                glib::spawn_future_local(async move {
                    while let Ok(frame) = rx1.recv().await {
                        rec_clone.borrow_mut().push(frame[0]);
                        if rec_clone.borrow().len() >= 4 {
                            break;
                        }
                        glib::timeout_future(std::time::Duration::from_millis(5)).await;
                    }
                    if let Some(t) = target1_w.upgrade() {
                        while !t.finished.get() {
                            glib::timeout_future(std::time::Duration::from_millis(1)).await;
                        }
                        t.main_loop.quit();
                    }
                });
            });

            main_loop1.run();

            assert!(target1.finished.get());
            assert_eq!(received.borrow().as_slice(), &[0, 1, 2, 3]);
            assert!(target1.resume_count.get() >= 1);
            assert!(
                target1.tick_count.get() <= 5,
                "idle loop spun {} times instead of pausing on backpressure",
                target1.tick_count.get()
            );

            // 2. Cancelling while suspended in frame_tx.send().await drops cleanly without re-arming idle.
            let main_loop2 = glib::MainLoop::new(None, false);
            let (tx2, rx2) = async_channel::bounded::<Vec<u8>>(1);
            let target2 = Rc::new(MockBackpressureTarget {
                frame_tx: tx2,
                idle_source: RefCell::new(None),
                frame_idx: Cell::new(0),
                total_frames: 5,
                tick_count: Cell::new(0),
                resume_count: Cell::new(0),
                cancelled: Cell::new(false),
                finished: Cell::new(false),
                export_gen: Cell::new(1),
                main_loop: main_loop2.clone(),
            });

            arm_pump_idle(&target2, 1);

            let target2_c = Rc::clone(&target2);
            glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
                // Pump must be paused in WaitBackpressure with idle_source == None.
                assert!(target2_c.idle_source.borrow().is_none());
                assert_eq!(target2_c.tick_count.get(), 2);

                // Simulate cancel_active_export(): bump gen, mark cancelled, close channel.
                target2_c.export_gen.set(2);
                target2_c.cancelled.set(true);
                target2_c.frame_tx.close();
                if let Some(src) = target2_c.idle_source.borrow_mut().take() {
                    src.remove();
                }
                drop(rx2);

                let ml = target2_c.main_loop.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(20), move || {
                    ml.quit();
                });
            });

            main_loop2.run();

            assert!(target2.idle_source.borrow().is_none());
            assert_eq!(target2.resume_count.get(), 0);
            assert!(!target2.finished.get());
            assert_eq!(target2.tick_count.get(), 2);
        })
        .expect("run glib default context");
}
