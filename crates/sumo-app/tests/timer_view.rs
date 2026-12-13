use chrono::{Local, SecondsFormat, TimeDelta, Utc};
use gtk4::gdk;
use sumo_app::theme::BASE_CSS;
use sumo_app::ui::timer_view::{
    count_today_solves, format_solve_timestamp, format_stat_summary, is_modifier_gdk_key,
    is_new_personal_best, toggle_solve_penalty, KeyAction, TimerInputController,
};
use sumo_core::timer::{compute_timer_stats, HOLD_THRESHOLD_MS};
use sumo_core::{CubeMode, SolvePenalty, SolveRecord, SolveSource, TimerPhase, TimerStartMode};
use sumo_storage::Storage;

fn make_solve(
    id: Option<i64>,
    mode: CubeMode,
    time_ms: u64,
    penalty: SolvePenalty,
    created_at: &str,
) -> SolveRecord {
    SolveRecord {
        id,
        cube_mode: mode,
        time_ms,
        penalty,
        scramble: "R U R' U'".to_string(),
        solution: None,
        source: Some(SolveSource::Manual),
        created_at: created_at.to_string(),
    }
}

#[test]
fn test_timer_input_controller_hold_key_repeat_and_zero_idle_tick() {
    let mut ctrl = TimerInputController::new(TimerStartMode::Hold);
    assert!(!ctrl.is_active());
    assert!(!ctrl.needs_tick());

    // Inactive timer ignores Spacebar completely (does not hijack other ViewStack tabs)
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 100),
        KeyAction::Ignored
    );
    assert_eq!(ctrl.phase(), TimerPhase::Idle);

    // Activate TimerView
    ctrl.set_active(true);
    assert!(ctrl.is_active());
    assert!(!ctrl.needs_tick());

    // First Space press enters Holding and requires tick callback
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 1_000),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 1_000
        })
    );
    assert!(ctrl.is_space_held());
    assert!(ctrl.needs_tick());

    // X11 / Wayland auto-repeat Space key-pressed events MUST NOT reset started_at_ms
    for repeat_t in [1_250, 1_500, 1_750, 1_999] {
        assert_eq!(
            ctrl.on_key_pressed(true, false, false, repeat_t),
            KeyAction::Ignored
        );
        assert_eq!(
            ctrl.phase(),
            TimerPhase::Holding {
                started_at_ms: 1_000
            }
        );
    }

    // Before 1000ms threshold: stays Holding
    assert_eq!(
        ctrl.on_tick(1_000 + HOLD_THRESHOLD_MS - 1),
        TimerPhase::Holding {
            started_at_ms: 1_000
        }
    );
    assert!(ctrl.needs_tick());

    // At 1000ms threshold: enters Ready and immediately stops needing tick callbacks (0% idle CPU)
    assert_eq!(ctrl.on_tick(1_000 + HOLD_THRESHOLD_MS), TimerPhase::Ready);
    assert!(!ctrl.needs_tick());

    // Further key repeats while Ready are ignored
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 2_200),
        KeyAction::Ignored
    );
    assert_eq!(ctrl.phase(), TimerPhase::Ready);

    // Release Space starts Running and re-enables tick callback
    assert_eq!(
        ctrl.on_key_released(true, 2_300),
        KeyAction::PhaseUpdated(TimerPhase::Running {
            started_at_ms: 2_300
        })
    );
    assert!(!ctrl.is_space_held());
    assert!(ctrl.needs_tick());

    // Standalone modifier keys and Ctrl/Alt shortcuts do NOT stop Running timer
    assert_eq!(
        ctrl.on_key_pressed(false, true, false, 5_000),
        KeyAction::Ignored
    );
    assert_eq!(
        ctrl.on_key_pressed(false, false, true, 5_100),
        KeyAction::Ignored
    );
    assert!(matches!(ctrl.phase(), TimerPhase::Running { .. }));

    // Any non-modifier key (e.g. Space) stops timer and cancels tick callback immediately
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 14_750),
        KeyAction::SolveCompleted { elapsed_ms: 12_450 }
    );
    assert_eq!(ctrl.phase(), TimerPhase::Stopped { elapsed_ms: 12_450 });
    assert!(!ctrl.needs_tick());

    // Holding the stop Space key longer does NOT immediately arm next solve via key-repeat
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 15_000),
        KeyAction::Ignored
    );
    assert_eq!(ctrl.phase(), TimerPhase::Stopped { elapsed_ms: 12_450 });

    // Releasing Space clears space_held; fresh Space press starts next Holding cycle
    assert_eq!(ctrl.on_key_released(true, 15_100), KeyAction::Ignored);
    assert!(!ctrl.is_space_held());
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 16_000),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 16_000
        })
    );
}

#[test]
fn test_timer_instant_mode_early_release_and_tab_deactivation() {
    // 1. Hold mode early release returns to Idle with zero tick
    let mut hold_ctrl = TimerInputController::new(TimerStartMode::Hold);
    hold_ctrl.set_active(true);
    hold_ctrl.on_key_pressed(true, false, false, 100);
    assert_eq!(
        hold_ctrl.on_key_released(true, 500),
        KeyAction::PhaseUpdated(TimerPhase::Idle)
    );
    assert!(!hold_ctrl.needs_tick());

    // 2. Switching ViewStack tab while Holding/Running immediately resets & cancels ticks
    hold_ctrl.on_key_pressed(true, false, false, 1_000);
    assert!(hold_ctrl.needs_tick());
    assert!(hold_ctrl.set_active(false));
    assert_eq!(hold_ctrl.phase(), TimerPhase::Idle);
    assert!(!hold_ctrl.needs_tick());
    assert!(!hold_ctrl.is_space_held());

    // 3. Instant mode starts immediately on press, ignores Space auto-repeat, stops on fresh key
    let mut instant_ctrl = TimerInputController::new(TimerStartMode::Instant);
    instant_ctrl.set_active(true);
    assert_eq!(
        instant_ctrl.on_key_pressed(true, false, false, 500),
        KeyAction::PhaseUpdated(TimerPhase::Running { started_at_ms: 500 })
    );
    assert!(instant_ctrl.needs_tick());
    // Key-repeat while Space is still held must not prematurely stop
    assert_eq!(
        instant_ctrl.on_key_pressed(true, false, false, 850),
        KeyAction::Ignored
    );
    assert_eq!(
        instant_ctrl.phase(),
        TimerPhase::Running { started_at_ms: 500 }
    );
    // Releasing Space keeps Running
    assert_eq!(instant_ctrl.on_key_released(true, 920), KeyAction::Ignored);
    // Pressing Return (non-Space non-modifier key) stops the timer
    assert_eq!(
        instant_ctrl.on_key_pressed(false, false, false, 8_240),
        KeyAction::SolveCompleted { elapsed_ms: 7_740 }
    );
    assert!(!instant_ctrl.needs_tick());

    // 4. Pointer hold-to-start + accessible Start/Stop button in Hold mode
    let mut ptr_ctrl = TimerInputController::new(TimerStartMode::Hold);
    ptr_ctrl.set_active(true);
    assert_eq!(
        ptr_ctrl.on_pointer_pressed(100),
        KeyAction::PhaseUpdated(TimerPhase::Holding { started_at_ms: 100 })
    );
    assert_eq!(
        ptr_ctrl.on_pointer_released(1_250),
        KeyAction::PhaseUpdated(TimerPhase::Running {
            started_at_ms: 1_250
        })
    );
    assert_eq!(
        ptr_ctrl.on_pointer_pressed(6_250),
        KeyAction::SolveCompleted { elapsed_ms: 5_000 }
    );

    // Accessible button starts immediately while keeping Hold config intact
    assert_eq!(
        ptr_ctrl.on_action_button_clicked(7_000),
        KeyAction::PhaseUpdated(TimerPhase::Running {
            started_at_ms: 7_000
        })
    );
    assert_eq!(ptr_ctrl.start_mode(), TimerStartMode::Hold);
    assert_eq!(
        ptr_ctrl.on_action_button_clicked(9_500),
        KeyAction::SolveCompleted { elapsed_ms: 2_500 }
    );
}

#[test]
fn test_personal_best_detection_penalty_toggles_and_sqlite_stats() {
    let ts = "2026-12-13T10:00:00Z";
    // Empty history -> no previous best to beat
    let candidate_ok = make_solve(None, CubeMode::Cube3x3, 10_500, SolvePenalty::Ok, ts);
    assert!(!is_new_personal_best(&[], &candidate_ok));

    // Only DNF in history -> no previous non-DNF best
    let prev_dnf = vec![make_solve(
        Some(1),
        CubeMode::Cube3x3,
        8_000,
        SolvePenalty::Dnf,
        ts,
    )];
    assert!(!is_new_personal_best(&prev_dnf, &candidate_ok));

    // History with 12.00 Ok and 9.00+2 (11.00 effective) -> 10.50 beats 11.00
    let prev_solves = vec![
        make_solve(Some(1), CubeMode::Cube3x3, 12_000, SolvePenalty::Ok, ts),
        make_solve(Some(2), CubeMode::Cube3x3, 9_000, SolvePenalty::Plus2, ts),
        make_solve(Some(3), CubeMode::Cube2x2, 3_000, SolvePenalty::Ok, ts),
    ];
    assert!(is_new_personal_best(&prev_solves, &candidate_ok));

    // Exact tie (11_000) or slower (11_200) or DNF is not a PB
    assert!(!is_new_personal_best(
        &prev_solves,
        &make_solve(None, CubeMode::Cube3x3, 11_000, SolvePenalty::Ok, ts)
    ));
    assert!(!is_new_personal_best(
        &prev_solves,
        &make_solve(None, CubeMode::Cube3x3, 11_200, SolvePenalty::Ok, ts)
    ));
    assert!(!is_new_personal_best(
        &prev_solves,
        &make_solve(None, CubeMode::Cube3x3, 5_000, SolvePenalty::Dnf, ts)
    ));

    // Penalty toggles
    assert_eq!(
        toggle_solve_penalty(SolvePenalty::Ok, SolvePenalty::Plus2),
        SolvePenalty::Plus2
    );
    assert_eq!(
        toggle_solve_penalty(SolvePenalty::Plus2, SolvePenalty::Plus2),
        SolvePenalty::Ok
    );
    assert_eq!(
        toggle_solve_penalty(SolvePenalty::Plus2, SolvePenalty::Dnf),
        SolvePenalty::Dnf
    );
    assert_eq!(
        toggle_solve_penalty(SolvePenalty::Dnf, SolvePenalty::Dnf),
        SolvePenalty::Ok
    );

    // SQLite persistence + penalty update + WCA Ao5/Ao12 stats formatting
    let mut storage = Storage::open_in_memory().expect("open in-memory storage");
    let mut inserted_ids = Vec::new();
    for i in 0..12u64 {
        let id = storage
            .add_timer_solve(&make_solve(
                None,
                CubeMode::Cube3x3,
                10_000 + i * 250,
                SolvePenalty::Ok,
                &format!("2026-12-13T10:{i:02}:00Z"),
            ))
            .expect("insert solve");
        inserted_ids.push(id);
    }

    let listed = storage
        .list_timer_solves(CubeMode::Cube3x3)
        .expect("list solves");
    let stats = compute_timer_stats(&listed);
    let summary = format_stat_summary(&stats);
    assert_eq!(summary.count, "12");
    assert_eq!(summary.best, "10.00");
    assert_ne!(summary.ao5, "--");
    assert_ne!(summary.ao5, "DNF");
    assert_ne!(summary.ao12, "--");
    assert_ne!(summary.mean, "--");

    // Mark newest 2 solves as DNF -> Ao5 (last 5) becomes "DNF" while Ao12 remains valid? Wait:
    // For Ao12, ceil(12 * 5%) = 1 trim each side, so 2 DNFs also makes Ao12 DNF!
    let newest_1 = inserted_ids[11];
    let newest_2 = inserted_ids[10];
    storage
        .update_timer_solve_penalty(newest_1, SolvePenalty::Dnf)
        .expect("mark newest 1 DNF");
    storage
        .update_timer_solve_penalty(newest_2, SolvePenalty::Dnf)
        .expect("mark newest 2 DNF");

    let listed_after_dnf = storage
        .list_timer_solves(CubeMode::Cube3x3)
        .expect("list solves after dnf");
    let summary_dnf = format_stat_summary(&compute_timer_stats(&listed_after_dnf));
    assert_eq!(summary_dnf.ao5, "DNF");
    assert_eq!(summary_dnf.ao12, "DNF");

    // Toggle newest_1 back to +2 -> Ao5 and Ao12 recover (only 1 DNF)
    storage
        .update_timer_solve_penalty(newest_1, SolvePenalty::Plus2)
        .expect("toggle newest 1 to +2");
    let listed_after_plus2 = storage
        .list_timer_solves(CubeMode::Cube3x3)
        .expect("list solves after +2");
    let summary_plus2 = format_stat_summary(&compute_timer_stats(&listed_after_plus2));
    assert_ne!(summary_plus2.ao5, "DNF");
    assert_ne!(summary_plus2.ao12, "DNF");

    // Delete 1 solve -> count = 11 -> Ao12 returns "--"
    storage
        .delete_timer_solve(newest_1)
        .expect("delete newest 1");
    let listed_11 = storage
        .list_timer_solves(CubeMode::Cube3x3)
        .expect("list 11 solves");
    let summary_11 = format_stat_summary(&compute_timer_stats(&listed_11));
    assert_eq!(summary_11.count, "11");
    assert_eq!(summary_11.ao12, "--");
}

#[test]
fn test_today_count_timestamp_modifier_keys_and_timer_css() {
    let today_local = Local::now().date_naive();
    let now_utc = Utc::now();
    let yesterday_utc = now_utc - TimeDelta::days(2);

    let solves = vec![
        make_solve(
            Some(1),
            CubeMode::Cube3x3,
            9_500,
            SolvePenalty::Ok,
            &now_utc.to_rfc3339_opts(SecondsFormat::Millis, true),
        ),
        make_solve(
            Some(2),
            CubeMode::Cube3x3,
            10_500,
            SolvePenalty::Ok,
            &yesterday_utc.to_rfc3339_opts(SecondsFormat::Millis, true),
        ),
    ];
    assert_eq!(count_today_solves(&solves, today_local), 1);
    assert!(!format_solve_timestamp("2026-12-13T10:15:00Z").is_empty());
    assert_eq!(format_solve_timestamp("not-a-timestamp"), "not-a-timestamp");

    assert!(is_modifier_gdk_key(gdk::Key::Shift_L));
    assert!(is_modifier_gdk_key(gdk::Key::Control_R));
    assert!(is_modifier_gdk_key(gdk::Key::Alt_L));
    assert!(is_modifier_gdk_key(gdk::Key::Caps_Lock));
    assert!(!is_modifier_gdk_key(gdk::Key::space));
    assert!(!is_modifier_gdk_key(gdk::Key::Return));

    assert!(BASE_CSS.contains(".sumo-timer-pad"));
    assert!(BASE_CSS.contains(".sumo-timer-holding"));
    assert!(BASE_CSS.contains(".sumo-timer-ready"));
    assert!(BASE_CSS.contains(".sumo-timer-clock"));
}

#[test]
fn test_clear_held_keys_resets_holding_and_ready_without_stuck_space_held() {
    // 1. Focus loss during Holding resets to Idle, clears space_held, and cancels tick requirement
    let mut ctrl = TimerInputController::new(TimerStartMode::Hold);
    ctrl.set_active(true);

    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 1_000),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 1_000
        })
    );
    assert!(ctrl.is_space_held());
    assert!(ctrl.needs_tick());

    assert!(ctrl.clear_held_keys());
    assert_eq!(ctrl.phase(), TimerPhase::Idle);
    assert!(!ctrl.is_space_held());
    assert!(!ctrl.needs_tick());

    // Subsequent Space release from unfocused/stale state is ignored, and fresh Space press works
    assert_eq!(ctrl.on_key_released(true, 1_100), KeyAction::Ignored);
    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 1_200),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 1_200
        })
    );
    assert!(ctrl.is_space_held());

    // 2. Focus loss while Ready also resets to Idle without leaving space_held stuck
    assert_eq!(ctrl.on_tick(1_200 + HOLD_THRESHOLD_MS), TimerPhase::Ready);
    assert!(ctrl.is_space_held());
    assert!(ctrl.clear_held_keys());
    assert_eq!(ctrl.phase(), TimerPhase::Idle);
    assert!(!ctrl.is_space_held());
    assert!(!ctrl.needs_tick());

    assert_eq!(
        ctrl.on_key_pressed(true, false, false, 2_500),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 2_500
        })
    );
    assert!(ctrl.clear_held_keys());

    // 3. Pointer hold cleared cleanly too
    assert_eq!(
        ctrl.on_pointer_pressed(3_000),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 3_000
        })
    );
    assert!(ctrl.clear_held_keys());
    assert_eq!(ctrl.phase(), TimerPhase::Idle);
    assert_eq!(
        ctrl.on_pointer_pressed(3_100),
        KeyAction::PhaseUpdated(TimerPhase::Holding {
            started_at_ms: 3_100
        })
    );

    // 4. Focus loss while Running (Instant mode) clears space_held without aborting the solve
    let mut instant_ctrl = TimerInputController::new(TimerStartMode::Instant);
    instant_ctrl.set_active(true);
    assert_eq!(
        instant_ctrl.on_key_pressed(true, false, false, 4_000),
        KeyAction::PhaseUpdated(TimerPhase::Running {
            started_at_ms: 4_000
        })
    );
    assert!(instant_ctrl.is_space_held());
    assert!(!instant_ctrl.clear_held_keys());
    assert!(!instant_ctrl.is_space_held());
    assert_eq!(
        instant_ctrl.phase(),
        TimerPhase::Running {
            started_at_ms: 4_000
        }
    );
    assert_eq!(
        instant_ctrl.on_key_pressed(true, false, false, 6_500),
        KeyAction::SolveCompleted { elapsed_ms: 2_500 }
    );
}
