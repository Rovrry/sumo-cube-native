//! WCA 1.0s hold-to-start speedcubing timer view with scramble generator, strict zero-idle-CPU
//! tick callbacks, key-repeat / focus guards, Ao5/Ao12/Mean stats, PB toast, and solve history.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use chrono::{DateTime, Local, NaiveDate, SecondsFormat, Utc};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::analyzer::SolveAnalysisInput;
use sumo_core::timer::{
    compute_timer_stats, effective_solve_time_ms, format_timer_ms, generate_scramble,
    HOLD_THRESHOLD_MS,
};
use sumo_core::{
    AppLocale, CubeMode, SolvePenalty, SolveRecord, SolveSource, TimerMachine, TimerPhase,
    TimerStartMode, TimerStats,
};
use sumo_services::audio::{play_sound_cue, SoundCue};

use crate::app_state::{AppState, StateEvent};
use crate::config::AiSettingsConfig;
use crate::ui::ai_report_dialog::open_ai_report_dialog;
use crate::ui::dialogs::{clear_box_children, show_toast, tr};

const STATS_CARD_COUNT_LIMIT: usize = 200;

/// Result of handling a keyboard or pointer trigger event in [`TimerInputController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Ignored,
    PhaseUpdated(TimerPhase),
    SolveCompleted { elapsed_ms: u64 },
}

/// Formatted string summary for the 5 WCA session statistic tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedTimerStats {
    pub count: String,
    pub best: String,
    pub ao5: String,
    pub ao12: String,
    pub mean: String,
}

/// Headless key-repeat, focus/activation, and pointer trigger controller wrapping [`TimerMachine`].
#[derive(Debug, Clone)]
pub struct TimerInputController {
    machine: TimerMachine,
    active: bool,
    space_held: bool,
    pointer_held: bool,
}

impl TimerInputController {
    /// Creates a new controller initialized to `Idle` and `active = false`.
    pub const fn new(start_mode: TimerStartMode) -> Self {
        Self {
            machine: TimerMachine::new(start_mode),
            active: false,
            space_held: false,
            pointer_held: false,
        }
    }

    /// Creates a controller with a custom hold threshold (for deterministic unit tests).
    pub const fn with_hold_threshold(start_mode: TimerStartMode, hold_threshold_ms: u64) -> Self {
        Self {
            machine: TimerMachine::with_hold_threshold(start_mode, hold_threshold_ms),
            active: false,
            space_held: false,
            pointer_held: false,
        }
    }

    /// Current underlying timer lifecycle phase.
    pub const fn phase(&self) -> TimerPhase {
        self.machine.phase()
    }

    /// Configured trigger start mode (`Hold` or `Instant`).
    pub const fn start_mode(&self) -> TimerStartMode {
        self.machine.start_mode()
    }

    /// Whether the Timer page is currently visible/active in the main `ViewStack`.
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Whether the Space key is currently held down (used to ignore X11/Wayland auto-repeat).
    pub const fn is_space_held(&self) -> bool {
        self.space_held
    }

    /// Returns `true` strictly during `Holding` or `Running` while the view is active.
    pub const fn needs_tick(&self) -> bool {
        self.active
            && matches!(
                self.machine.phase(),
                TimerPhase::Holding { .. } | TimerPhase::Running { .. }
            )
    }

    /// Updates page active status; when deactivated, cancels held state and resets mid-flight phases.
    ///
    /// Returns `true` if the timer phase changed and UI should refresh.
    pub fn set_active(&mut self, active: bool) -> bool {
        self.active = active;
        if !active {
            self.space_held = false;
            self.pointer_held = false;
            if !matches!(
                self.machine.phase(),
                TimerPhase::Idle | TimerPhase::Stopped { .. }
            ) {
                self.machine.reset();
                return true;
            }
        }
        false
    }

    /// Updates the trigger start mode (`Hold` vs `Instant`), resetting any pending hold state.
    pub fn set_start_mode(&mut self, start_mode: TimerStartMode) -> TimerPhase {
        self.machine.set_start_mode(start_mode);
        if matches!(
            self.machine.phase(),
            TimerPhase::Holding { .. } | TimerPhase::Ready
        ) {
            self.space_held = false;
            self.pointer_held = false;
            return self.machine.reset();
        }
        self.machine.phase()
    }

    /// Clears held key/pointer tracking (e.g. if focus moved into a modal dialog mid-hold).
    pub fn clear_held_keys(&mut self) -> bool {
        self.space_held = false;
        self.pointer_held = false;
        if matches!(
            self.machine.phase(),
            TimerPhase::Holding { .. } | TimerPhase::Ready
        ) {
            self.machine.reset();
            return true;
        }
        false
    }

    /// Resets the timer phase back to [`TimerPhase::Idle`].
    pub fn reset(&mut self) -> TimerPhase {
        self.space_held = false;
        self.pointer_held = false;
        self.machine.reset()
    }

    /// Returns active or final elapsed time in milliseconds at `now_ms`.
    pub const fn elapsed_ms(&self, now_ms: u64) -> u64 {
        self.machine.elapsed_ms(now_ms)
    }

    /// Handles a key-press event, ignoring modifier keys, shortcuts, and Space auto-repeats.
    pub fn on_key_pressed(
        &mut self,
        is_space: bool,
        is_modifier_key: bool,
        has_shortcut_mod: bool,
        now_ms: u64,
    ) -> KeyAction {
        if !self.active || has_shortcut_mod || is_modifier_key {
            return KeyAction::Ignored;
        }

        match self.machine.phase() {
            TimerPhase::Running { .. } => {
                // In Instant mode, holding Space after start emits auto-repeat key-pressed events;
                // ignore Space while `space_held` is still true so auto-repeat cannot stop early.
                if is_space && self.space_held {
                    return KeyAction::Ignored;
                }
                if is_space {
                    self.space_held = true;
                }
                if let TimerPhase::Stopped { elapsed_ms } = self.machine.stop(now_ms) {
                    KeyAction::SolveCompleted { elapsed_ms }
                } else {
                    KeyAction::Ignored
                }
            }
            TimerPhase::Idle | TimerPhase::Stopped { .. } => {
                if !is_space || self.space_held {
                    return KeyAction::Ignored;
                }
                self.space_held = true;
                KeyAction::PhaseUpdated(self.machine.press(now_ms))
            }
            TimerPhase::Holding { .. } | TimerPhase::Ready => KeyAction::Ignored,
        }
    }

    /// Handles a key-release event for the Space key.
    pub fn on_key_released(&mut self, is_space: bool, now_ms: u64) -> KeyAction {
        if !self.active || !is_space || !self.space_held {
            return KeyAction::Ignored;
        }
        self.space_held = false;
        match self.machine.phase() {
            TimerPhase::Holding { .. } | TimerPhase::Ready => {
                KeyAction::PhaseUpdated(self.machine.release(now_ms))
            }
            TimerPhase::Idle | TimerPhase::Running { .. } | TimerPhase::Stopped { .. } => {
                KeyAction::Ignored
            }
        }
    }

    /// Handles a pointer/touch press on the main timer pad.
    pub fn on_pointer_pressed(&mut self, now_ms: u64) -> KeyAction {
        if !self.active {
            return KeyAction::Ignored;
        }
        match self.machine.phase() {
            TimerPhase::Running { .. } => {
                self.pointer_held = false;
                if let TimerPhase::Stopped { elapsed_ms } = self.machine.stop(now_ms) {
                    KeyAction::SolveCompleted { elapsed_ms }
                } else {
                    KeyAction::Ignored
                }
            }
            TimerPhase::Idle | TimerPhase::Stopped { .. } => {
                if self.pointer_held {
                    return KeyAction::Ignored;
                }
                self.pointer_held = true;
                KeyAction::PhaseUpdated(self.machine.press(now_ms))
            }
            TimerPhase::Holding { .. } | TimerPhase::Ready => KeyAction::Ignored,
        }
    }

    /// Handles a pointer/touch release on the main timer pad.
    pub fn on_pointer_released(&mut self, now_ms: u64) -> KeyAction {
        if !self.active || !self.pointer_held {
            return KeyAction::Ignored;
        }
        self.pointer_held = false;
        match self.machine.phase() {
            TimerPhase::Holding { .. } | TimerPhase::Ready => {
                KeyAction::PhaseUpdated(self.machine.release(now_ms))
            }
            TimerPhase::Idle | TimerPhase::Running { .. } | TimerPhase::Stopped { .. } => {
                KeyAction::Ignored
            }
        }
    }

    /// Handles clicking the accessible Start / Stop button (starts immediately even in Hold mode).
    pub fn on_action_button_clicked(&mut self, now_ms: u64) -> KeyAction {
        if !self.active {
            return KeyAction::Ignored;
        }
        match self.machine.phase() {
            TimerPhase::Running { .. } => {
                self.space_held = false;
                self.pointer_held = false;
                if let TimerPhase::Stopped { elapsed_ms } = self.machine.stop(now_ms) {
                    KeyAction::SolveCompleted { elapsed_ms }
                } else {
                    KeyAction::Ignored
                }
            }
            TimerPhase::Idle | TimerPhase::Stopped { .. } => {
                self.space_held = false;
                self.pointer_held = false;
                let prev_mode = self.machine.start_mode();
                self.machine.set_start_mode(TimerStartMode::Instant);
                let next = self.machine.press(now_ms);
                self.machine.set_start_mode(prev_mode);
                KeyAction::PhaseUpdated(next)
            }
            TimerPhase::Holding { .. } | TimerPhase::Ready => KeyAction::Ignored,
        }
    }

    /// Advances hold evaluation at `now_ms`.
    pub fn on_tick(&mut self, now_ms: u64) -> TimerPhase {
        self.machine.tick(now_ms)
    }
}

/// Returns `true` when `solve` is a 3×3 solve carrying both non-empty scramble and solution moves.
pub fn is_solve_ai_analyzable(solve: &SolveRecord) -> bool {
    solve.cube_mode == CubeMode::Cube3x3
        && !solve.scramble.trim().is_empty()
        && solve
            .solution
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

/// Builds a [`SolveAnalysisInput`] from a persisted 3×3 [`SolveRecord`] when both scramble and solution are present.
pub fn solve_record_to_analysis_input(
    solve: &SolveRecord,
    solve_num: usize,
    ai_cfg: &AiSettingsConfig,
) -> Option<SolveAnalysisInput> {
    if !is_solve_ai_analyzable(solve) {
        return None;
    }

    let time_str = format_timer_ms(Some(solve.time_ms), solve.penalty);
    Some(SolveAnalysisInput {
        title: format!("#{solve_num} · {time_str}"),
        scramble: solve.scramble.clone(),
        inspection: None,
        solution: solve.solution.clone().unwrap_or_default(),
        total_duration_ms: solve.time_ms,
        move_timestamps_ms: None,
        pause_threshold_mode: ai_cfg.pause_threshold_mode,
        custom_pause_threshold_ms: Some(ai_cfg.custom_pause_threshold_ms),
    })
}

/// Returns `true` if `new_solve` is non-DNF and strictly beats the previous best non-DNF solve
/// time in `previous_solves` for the same `CubeMode`.
pub fn is_new_personal_best(previous_solves: &[SolveRecord], new_solve: &SolveRecord) -> bool {
    let Some(new_effective) = effective_solve_time_ms(new_solve) else {
        return false;
    };
    let prev_best = previous_solves
        .iter()
        .filter(|s| s.cube_mode == new_solve.cube_mode)
        .filter_map(effective_solve_time_ms)
        .min();
    matches!(prev_best, Some(best) if new_effective < best)
}

/// Toggles `target` penalty against `current` (`target` -> `Ok`, otherwise -> `target`).
pub const fn toggle_solve_penalty(current: SolvePenalty, target: SolvePenalty) -> SolvePenalty {
    if current as u8 == target as u8 {
        SolvePenalty::Ok
    } else {
        target
    }
}

/// Formats [`TimerStats`] into user-facing WCA strings (`--` when insufficient solves, `DNF` when
/// trimmed average has too many DNFs).
pub fn format_stat_summary(stats: &TimerStats) -> FormattedTimerStats {
    let ao5 = if stats.count < 5 {
        "--".to_string()
    } else if stats.ao5_ms.is_none() {
        "DNF".to_string()
    } else {
        format_timer_ms(stats.ao5_ms, SolvePenalty::Ok)
    };

    let ao12 = if stats.count < 12 {
        "--".to_string()
    } else if stats.ao12_ms.is_none() {
        "DNF".to_string()
    } else {
        format_timer_ms(stats.ao12_ms, SolvePenalty::Ok)
    };

    FormattedTimerStats {
        count: stats.count.to_string(),
        best: format_timer_ms(stats.best_ms, SolvePenalty::Ok),
        ao5,
        ao12,
        mean: format_timer_ms(stats.mean_ms, SolvePenalty::Ok),
    }
}

/// Counts how many solves in `solves` occurred on `today_local_date`.
pub fn count_today_solves(solves: &[SolveRecord], today_local_date: NaiveDate) -> usize {
    solves
        .iter()
        .filter(|solve| {
            DateTime::parse_from_rfc3339(solve.created_at.trim())
                .ok()
                .is_some_and(|dt| dt.with_timezone(&Local).date_naive() == today_local_date)
        })
        .count()
}

/// Formats an RFC3339 solve timestamp into compact local `MM-DD HH:MM` display text.
pub fn format_solve_timestamp(raw: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw.trim()) {
        return dt.with_timezone(&Local).format("%m-%d %H:%M").to_string();
    }
    raw.chars().take(16).collect()
}

/// Returns `true` if `key` is a standalone modifier or lock key that should not stop a running timer.
pub fn is_modifier_gdk_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Hyper_L
            | gdk::Key::Hyper_R
            | gdk::Key::Caps_Lock
            | gdk::Key::Shift_Lock
            | gdk::Key::Num_Lock
            | gdk::Key::Scroll_Lock
            | gdk::Key::ISO_Level3_Shift
            | gdk::Key::ISO_Level5_Shift
            | gdk::Key::Mode_switch
    )
}

/// Returns `true` if `widget` or any of its GTK ancestors is a text input (`Editable` or `TextView`)
/// or an active popover menu.
pub fn is_text_input_widget(widget: &gtk4::Widget) -> bool {
    let mut cur = Some(widget.clone());
    while let Some(w) = cur {
        if w.is::<gtk4::Editable>() || w.is::<gtk4::TextView>() || w.is::<gtk4::Popover>() {
            return true;
        }
        cur = w.parent();
    }
    false
}

/// Returns `true` when `window`'s current focused widget is a mapped text input (`Editable` / `TextView`)
/// or popover.
pub fn is_text_input_focused(window: &adw::ApplicationWindow) -> bool {
    gtk4::prelude::RootExt::focus(window).is_some_and(|w| w.is_mapped() && is_text_input_widget(&w))
}

/// Returns `true` if any `adw::Dialog` or secondary modal `gtk4::Window` is currently open over `window`.
pub fn has_active_modal_or_dialog(window: &adw::ApplicationWindow) -> bool {
    if window.dialogs().n_items() > 0 {
        return true;
    }
    let self_win = window.upcast_ref::<gtk4::Window>();
    let toplevels = gtk4::Window::toplevels();
    for idx in 0..toplevels.n_items() {
        if let Some(obj) = toplevels.item(idx) {
            if let Ok(win) = obj.downcast::<gtk4::Window>() {
                if &win != self_win && win.is_visible() && (win.is_modal() || win.is_active()) {
                    return true;
                }
            }
        }
    }
    false
}

/// WCA 1.0s hold-to-start speedcubing timer page mounted inside `MainWindow`'s `ViewStack`.
#[derive(Clone)]
pub struct TimerView {
    root: gtk4::Box,
    inner: Rc<TimerViewInner>,
}

type AiReportCallback = Rc<dyn Fn(SolveAnalysisInput)>;

struct TimerViewInner {
    root_weak: glib::WeakRef<gtk4::Box>,
    state: AppState,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    on_open_ai_report: RefCell<Option<AiReportCallback>>,
    epoch: Instant,
    controller: RefCell<TimerInputController>,
    tick_id: RefCell<Option<gtk4::TickCallbackId>>,
    current_mode: Cell<CubeMode>,
    locale: Cell<AppLocale>,
    current_scramble: RefCell<String>,
    solves_cache: RefCell<Vec<SolveRecord>>,
    latest_solve_id: Cell<Option<i64>>,
    syncing_controls: Cell<bool>,
    self_mutating: Cell<bool>,

    mode_buttons: Vec<(CubeMode, gtk4::ToggleButton)>,
    hold_btn: gtk4::ToggleButton,
    instant_btn: gtk4::ToggleButton,
    today_pill: gtk4::Label,

    scramble_title_lbl: gtk4::Label,
    scramble_label: gtk4::Label,
    next_scramble_btn: gtk4::Button,
    copy_scramble_btn: gtk4::Button,

    pad_box: gtk4::Box,
    status_pill: gtk4::Label,
    clock_label: gtk4::Label,
    hold_progress: gtk4::ProgressBar,
    hint_label: gtk4::Label,

    action_btn: gtk4::Button,
    reset_btn: gtk4::Button,
    latest_plus2_btn: gtk4::ToggleButton,
    latest_dnf_btn: gtk4::ToggleButton,
    latest_delete_btn: gtk4::Button,

    stat_count_title: gtk4::Label,
    stat_count_val: gtk4::Label,
    stat_best_title: gtk4::Label,
    stat_best_val: gtk4::Label,
    stat_ao5_title: gtk4::Label,
    stat_ao5_val: gtk4::Label,
    stat_ao12_title: gtk4::Label,
    stat_ao12_val: gtk4::Label,
    stat_mean_title: gtk4::Label,
    stat_mean_val: gtk4::Label,

    history_title_lbl: gtk4::Label,
    history_count_pill: gtk4::Label,
    history_stack: gtk4::Stack,
    history_empty_lbl: gtk4::Label,
    history_list: gtk4::ListBox,
}

impl TimerViewInner {
    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl TimerView {
    /// Builds the WCA 1.0s hold timer view bound to shared `state` and `toast_overlay`.
    pub fn new(state: AppState, toast_overlay: adw::ToastOverlay) -> Self {
        let cfg = state.config();
        let locale = cfg.locale;
        let current_mode = state.borrow().current_mode;

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.add_css_class("sumo-canvas");
        root.set_hexpand(true);
        root.set_vexpand(true);

        // Top toolbar: Puzzle Mode (2x2 / 3x3 / 4x4) + Trigger Mode (Hold 1.0s / Instant) + Today pill
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        toolbar.add_css_class("sumo-timer-toolbar");

        let mode_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        mode_seg.add_css_class("sumo-segmented");
        let mut mode_buttons = Vec::with_capacity(CubeMode::ALL.len());
        let mut mode_head: Option<gtk4::ToggleButton> = None;
        for mode in CubeMode::ALL {
            let label = match mode {
                CubeMode::Cube2x2 => "2×2",
                CubeMode::Cube3x3 => "3×3",
                CubeMode::Cube4x4 => "4×4",
            };
            let btn = gtk4::ToggleButton::with_label(label);
            btn.add_css_class("sumo-seg-btn");
            if let Some(ref head) = mode_head {
                btn.set_group(Some(head));
            } else {
                mode_head = Some(btn.clone());
            }
            btn.set_active(mode == current_mode);
            mode_seg.append(&btn);
            mode_buttons.push((mode, btn));
        }
        toolbar.append(&mode_seg);

        let trigger_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        trigger_seg.add_css_class("sumo-segmented");
        let hold_btn = gtk4::ToggleButton::with_label(sumo_core::t("timer.holdMode", locale));
        hold_btn.add_css_class("sumo-seg-btn");
        let instant_btn = gtk4::ToggleButton::with_label(sumo_core::t("timer.instantMode", locale));
        instant_btn.add_css_class("sumo-seg-btn");
        instant_btn.set_group(Some(&hold_btn));
        hold_btn.set_active(cfg.timer_start_mode == TimerStartMode::Hold);
        instant_btn.set_active(cfg.timer_start_mode == TimerStartMode::Instant);
        trigger_seg.append(&hold_btn);
        trigger_seg.append(&instant_btn);
        toolbar.append(&trigger_seg);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        toolbar.append(&spacer);

        let today_pill = gtk4::Label::new(None);
        today_pill.add_css_class("sumo-pill");
        today_pill.add_css_class("sumo-pill-accent");
        toolbar.append(&today_pill);

        root.append(&toolbar);

        // Main Split Content: Left Timer Stage | Right Stats & History Sidebar
        let body_split = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        body_split.set_hexpand(true);
        body_split.set_vexpand(true);

        // Left Stage
        let stage = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        stage.set_hexpand(true);
        stage.set_vexpand(true);
        stage.set_margin_top(16);
        stage.set_margin_bottom(16);
        stage.set_margin_start(18);
        stage.set_margin_end(18);

        // Scramble Card
        let scramble_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        scramble_card.add_css_class("sumo-card");

        let scramble_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let scramble_title_lbl =
            gtk4::Label::new(Some(sumo_core::t("timer.scrambleLabel", locale)));
        scramble_title_lbl.add_css_class("sumo-section-title");
        scramble_title_lbl.set_xalign(0.0);
        scramble_title_lbl.set_hexpand(true);
        scramble_hdr.append(&scramble_title_lbl);

        let copy_scramble_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_scramble_btn.add_css_class("sumo-btn-ghost");
        copy_scramble_btn.add_css_class("sumo-mini-btn");
        scramble_hdr.append(&copy_scramble_btn);

        let next_scramble_btn = gtk4::Button::new();
        next_scramble_btn.add_css_class("sumo-btn-ghost");
        next_scramble_btn.add_css_class("sumo-mini-btn");
        scramble_hdr.append(&next_scramble_btn);

        scramble_card.append(&scramble_hdr);

        let scramble_label = gtk4::Label::new(None);
        scramble_label.add_css_class("sumo-timer-scramble");
        scramble_label.set_wrap(true);
        scramble_label.set_justify(gtk4::Justification::Center);
        scramble_label.set_halign(gtk4::Align::Center);
        scramble_card.append(&scramble_label);

        stage.append(&scramble_card);

        // Central Interactive Timer Pad (holdable via Spacebar or Mouse/Touch)
        let pad_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        pad_box.add_css_class("sumo-timer-pad");
        pad_box.set_hexpand(true);
        pad_box.set_vexpand(true);
        pad_box.set_valign(gtk4::Align::Fill);
        pad_box.set_focusable(true);

        let pad_center = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        pad_center.set_valign(gtk4::Align::Center);
        pad_center.set_halign(gtk4::Align::Center);
        pad_center.set_vexpand(true);

        let status_pill = gtk4::Label::new(None);
        status_pill.add_css_class("sumo-pill");
        status_pill.set_halign(gtk4::Align::Center);
        pad_center.append(&status_pill);

        let clock_label = gtk4::Label::new(Some("0.00"));
        clock_label.add_css_class("sumo-timer-clock");
        clock_label.set_halign(gtk4::Align::Center);
        pad_center.append(&clock_label);

        let hold_progress = gtk4::ProgressBar::new();
        hold_progress.add_css_class("sumo-timer-hold-bar");
        hold_progress.set_size_request(240, -1);
        hold_progress.set_halign(gtk4::Align::Center);
        hold_progress.set_fraction(0.0);
        pad_center.append(&hold_progress);

        let hint_label = gtk4::Label::new(None);
        hint_label.add_css_class("sumo-muted");
        hint_label.add_css_class("caption");
        hint_label.set_wrap(true);
        hint_label.set_justify(gtk4::Justification::Center);
        hint_label.set_halign(gtk4::Align::Center);
        pad_center.append(&hint_label);

        pad_box.append(&pad_center);
        stage.append(&pad_box);

        // Sibling Accessible Control Bar + Latest Solve Quick Penalty Row
        let controls_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let action_btn = gtk4::Button::new();
        action_btn.add_css_class("sumo-btn-primary");
        controls_row.append(&action_btn);

        let reset_btn = gtk4::Button::with_label(sumo_core::t("common.reset", locale));
        reset_btn.add_css_class("sumo-btn-ghost");
        controls_row.append(&reset_btn);

        let ctrl_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        ctrl_spacer.set_hexpand(true);
        controls_row.append(&ctrl_spacer);

        let latest_plus2_btn = gtk4::ToggleButton::with_label("+2");
        latest_plus2_btn.add_css_class("sumo-btn-ghost");
        latest_plus2_btn.add_css_class("sumo-timer-penalty-btn");
        latest_plus2_btn.add_css_class("sumo-timer-penalty-plus2");
        controls_row.append(&latest_plus2_btn);

        let latest_dnf_btn = gtk4::ToggleButton::with_label("DNF");
        latest_dnf_btn.add_css_class("sumo-btn-ghost");
        latest_dnf_btn.add_css_class("sumo-timer-penalty-btn");
        latest_dnf_btn.add_css_class("sumo-timer-penalty-dnf");
        controls_row.append(&latest_dnf_btn);

        let latest_delete_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        latest_delete_btn.add_css_class("sumo-btn-ghost");
        latest_delete_btn.add_css_class("sumo-mini-btn");
        controls_row.append(&latest_delete_btn);

        stage.append(&controls_row);
        body_split.append(&stage);

        // Right Floating Glass Sidebar: Stats Cards + History List
        let sidebar = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        sidebar.add_css_class("sumo-timer-sidebar");
        sidebar.set_overflow(gtk4::Overflow::Hidden);
        sidebar.set_size_request(340, -1);
        sidebar.set_vexpand(true);
        sidebar.set_margin_top(12);
        sidebar.set_margin_bottom(14);
        sidebar.set_margin_end(14);

        let sidebar_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        sidebar_inner.set_margin_top(14);
        sidebar_inner.set_margin_bottom(14);
        sidebar_inner.set_margin_start(14);
        sidebar_inner.set_margin_end(14);
        sidebar_inner.set_vexpand(true);

        // Stats Grid (Count, Best, Ao5, Ao12, Mean)
        let stats_grid = gtk4::FlowBox::new();
        stats_grid.set_selection_mode(gtk4::SelectionMode::None);
        stats_grid.set_homogeneous(true);
        stats_grid.set_min_children_per_line(2);
        stats_grid.set_max_children_per_line(3);
        stats_grid.set_column_spacing(8);
        stats_grid.set_row_spacing(8);

        let (count_card, stat_count_title, stat_count_val) = build_stat_tile("0");
        let (best_card, stat_best_title, stat_best_val) = build_stat_tile("--");
        let (ao5_card, stat_ao5_title, stat_ao5_val) = build_stat_tile("--");
        let (ao12_card, stat_ao12_title, stat_ao12_val) = build_stat_tile("--");
        let (mean_card, stat_mean_title, stat_mean_val) = build_stat_tile("--");

        stats_grid.append(&count_card);
        stats_grid.append(&best_card);
        stats_grid.append(&ao5_card);
        stats_grid.append(&ao12_card);
        stats_grid.append(&mean_card);
        sidebar_inner.append(&stats_grid);

        // History Section Header
        let hist_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let history_title_lbl = gtk4::Label::new(Some(sumo_core::t("timer.history", locale)));
        history_title_lbl.add_css_class("sumo-section-title");
        history_title_lbl.set_xalign(0.0);
        history_title_lbl.set_hexpand(true);
        hist_hdr.append(&history_title_lbl);

        let history_count_pill = gtk4::Label::new(Some("0"));
        history_count_pill.add_css_class("sumo-pill");
        hist_hdr.append(&history_count_pill);
        sidebar_inner.append(&hist_hdr);

        // History Stack (empty | scrolled list)
        let history_stack = gtk4::Stack::new();
        history_stack.set_hexpand(true);
        history_stack.set_vexpand(true);

        let history_empty_lbl = gtk4::Label::new(Some(sumo_core::t("timer.empty", locale)));
        history_empty_lbl.add_css_class("sumo-muted");
        history_empty_lbl.set_wrap(true);
        history_empty_lbl.set_justify(gtk4::Justification::Center);
        history_empty_lbl.set_valign(gtk4::Align::Center);
        history_empty_lbl.set_halign(gtk4::Align::Center);

        let history_list = gtk4::ListBox::new();
        history_list.set_selection_mode(gtk4::SelectionMode::None);
        history_list.add_css_class("boxed-list");

        let history_scroll = gtk4::ScrolledWindow::new();
        history_scroll.set_hexpand(true);
        history_scroll.set_vexpand(true);
        history_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        history_scroll.set_child(Some(&history_list));

        history_stack.add_named(&history_empty_lbl, Some("empty"));
        history_stack.add_named(&history_scroll, Some("list"));
        history_stack.set_visible_child_name("empty");
        sidebar_inner.append(&history_stack);

        sidebar.append(&sidebar_inner);
        body_split.append(&sidebar);
        root.append(&body_split);

        let initial_scramble = generate_scramble_for_mode(current_mode);
        scramble_label.set_text(&initial_scramble);

        let inner = Rc::new(TimerViewInner {
            root_weak: root.downgrade(),
            state: state.clone(),
            toast_weak: toast_overlay.downgrade(),
            on_open_ai_report: RefCell::new(None),
            epoch: Instant::now(),
            controller: RefCell::new(TimerInputController::new(cfg.timer_start_mode)),
            tick_id: RefCell::new(None),
            current_mode: Cell::new(current_mode),
            locale: Cell::new(locale),
            current_scramble: RefCell::new(initial_scramble),
            solves_cache: RefCell::new(Vec::new()),
            latest_solve_id: Cell::new(None),
            syncing_controls: Cell::new(false),
            self_mutating: Cell::new(false),
            mode_buttons: mode_buttons.clone(),
            hold_btn: hold_btn.clone(),
            instant_btn: instant_btn.clone(),
            today_pill,
            scramble_title_lbl,
            scramble_label,
            next_scramble_btn,
            copy_scramble_btn,
            pad_box,
            status_pill,
            clock_label,
            hold_progress,
            hint_label,
            action_btn,
            reset_btn,
            latest_plus2_btn,
            latest_dnf_btn,
            latest_delete_btn,
            stat_count_title,
            stat_count_val,
            stat_best_title,
            stat_best_val,
            stat_ao5_title,
            stat_ao5_val,
            stat_ao12_title,
            stat_ao12_val,
            stat_mean_title,
            stat_mean_val,
            history_title_lbl,
            history_count_pill,
            history_stack,
            history_empty_lbl,
            history_list,
        });

        wire_toolbar_controls(&inner);
        wire_pad_and_actions(&inner);
        apply_localized_labels(&inner);
        reload_solves_and_ui(&inner);
        sync_timer_display_and_tick(&inner);

        let sub_id = {
            let inner_weak = Rc::downgrade(&inner);
            state.subscribe(move |event| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                match event {
                    StateEvent::ModeChanged => {
                        let mode = inner_ref.state.borrow().current_mode;
                        if inner_ref.current_mode.replace(mode) != mode {
                            cancel_tick_loop(&inner_ref);
                            inner_ref.controller.borrow_mut().reset();
                            inner_ref.latest_solve_id.set(None);
                            sync_mode_toggles(&inner_ref, mode);
                            generate_next_scramble(&inner_ref);
                            reload_solves_and_ui(&inner_ref);
                            sync_timer_display_and_tick(&inner_ref);
                        }
                    }
                    StateEvent::ConfigChanged => {
                        let cfg = inner_ref.state.config();
                        let locale_changed = inner_ref.locale.replace(cfg.locale) != cfg.locale;
                        let mode_changed =
                            inner_ref.controller.borrow().start_mode() != cfg.timer_start_mode;
                        if mode_changed {
                            inner_ref
                                .controller
                                .borrow_mut()
                                .set_start_mode(cfg.timer_start_mode);
                            sync_trigger_toggles(&inner_ref, cfg.timer_start_mode);
                            if !inner_ref.controller.borrow().needs_tick() {
                                cancel_tick_loop(&inner_ref);
                            }
                        }
                        if locale_changed || mode_changed {
                            apply_localized_labels(&inner_ref);
                            reload_solves_and_ui(&inner_ref);
                            sync_timer_display_and_tick(&inner_ref);
                        }
                    }
                    StateEvent::TimerMutated => {
                        if !inner_ref.self_mutating.get() {
                            reload_solves_and_ui(&inner_ref);
                        }
                    }
                    StateEvent::ThemeChanged
                    | StateEvent::SelectionChanged
                    | StateEvent::LibraryMutated => {}
                }
            })
        };

        let sub_slot = Rc::new(Cell::new(Some(sub_id)));
        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        {
            let state_clone = state;
            root.connect_destroy(move |_| {
                if let Some(id) = sub_slot.take() {
                    state_clone.unsubscribe(id);
                }
                if let Some(inner_ref) = keep.borrow_mut().take() {
                    inner_ref.controller.borrow_mut().set_active(false);
                    cancel_tick_loop(&inner_ref);
                }
            });
        }

        Self { root, inner }
    }

    /// Returns the root GTK widget for mounting inside `MainWindow`'s `ViewStack`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Registers a callback invoked when the user clicks "AI 复盘" on a 3×3 history row.
    pub fn set_on_open_ai_report(&self, cb: Rc<dyn Fn(SolveAnalysisInput)>) {
        *self.inner.on_open_ai_report.borrow_mut() = Some(cb);
    }

    /// Activates or deactivates the timer view when switching `adw::ViewStack` pages.
    ///
    /// Deactivating immediately cancels any running `add_tick_callback` (0% idle CPU) and
    /// releases held key state so switching away never hijacks Spacebar on other pages.
    pub fn set_active(&self, active: bool) {
        let phase_reset = self.inner.controller.borrow_mut().set_active(active);
        if !active {
            cancel_tick_loop(&self.inner);
        }
        if phase_reset || !active {
            sync_timer_display_and_tick(&self.inner);
        }
    }

    /// Returns `true` when the Timer page is currently active in `adw::ViewStack`.
    pub fn is_active(&self) -> bool {
        self.inner.controller.borrow().is_active()
    }

    /// Clears held Space/pointer state if a modal dialog or text entry takes focus mid-hold.
    pub fn clear_held_keys(&self) {
        if self.inner.controller.borrow_mut().clear_held_keys() {
            cancel_tick_loop(&self.inner);
            sync_timer_display_and_tick(&self.inner);
        }
    }

    /// Routes a window-level key press into the timer when active and safe.
    pub fn handle_window_key_pressed(
        &self,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> glib::Propagation {
        let has_shortcut_mod = mods.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK
                | gdk::ModifierType::META_MASK,
        );
        let is_space = key == gdk::Key::space;
        let is_mod_key = is_modifier_gdk_key(key);
        let now_ms = self.inner.monotonic_ms();

        let action = self.inner.controller.borrow_mut().on_key_pressed(
            is_space,
            is_mod_key,
            has_shortcut_mod,
            now_ms,
        );

        match action {
            KeyAction::SolveCompleted { elapsed_ms } => {
                finalize_solve(&self.inner, elapsed_ms);
                glib::Propagation::Stop
            }
            KeyAction::PhaseUpdated(_) => {
                sync_timer_display_and_tick(&self.inner);
                glib::Propagation::Stop
            }
            KeyAction::Ignored => {
                if is_space && !has_shortcut_mod && !is_mod_key && self.is_active() {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        }
    }

    /// Routes a window-level key release into the timer.
    pub fn handle_window_key_released(&self, key: gdk::Key) {
        let is_space = key == gdk::Key::space;
        let now_ms = self.inner.monotonic_ms();
        let action = self
            .inner
            .controller
            .borrow_mut()
            .on_key_released(is_space, now_ms);
        if let KeyAction::PhaseUpdated(_) = action {
            sync_timer_display_and_tick(&self.inner);
        }
    }
}

fn build_stat_tile(initial_val: &str) -> (gtk4::Box, gtk4::Label, gtk4::Label) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    card.add_css_class("sumo-timer-stat-card");

    let title = gtk4::Label::new(None);
    title.add_css_class("sumo-muted");
    title.add_css_class("caption");
    title.set_xalign(0.0);

    let val = gtk4::Label::new(Some(initial_val));
    val.add_css_class("sumo-timer-stat-value");
    val.set_xalign(0.0);

    card.append(&title);
    card.append(&val);
    (card, title, val)
}

fn generate_scramble_for_mode(mode: CubeMode) -> String {
    let mut rng = rand::rng();
    generate_scramble(mode, &mut rng)
}

fn generate_next_scramble(inner: &Rc<TimerViewInner>) {
    let next = generate_scramble_for_mode(inner.current_mode.get());
    *inner.current_scramble.borrow_mut() = next.clone();
    inner.scramble_label.set_text(&next);
}

fn sync_mode_toggles(inner: &Rc<TimerViewInner>, mode: CubeMode) {
    inner.syncing_controls.set(true);
    for (m, btn) in &inner.mode_buttons {
        btn.set_active(*m == mode);
    }
    inner.syncing_controls.set(false);
}

fn sync_trigger_toggles(inner: &Rc<TimerViewInner>, start_mode: TimerStartMode) {
    inner.syncing_controls.set(true);
    inner
        .hold_btn
        .set_active(start_mode == TimerStartMode::Hold);
    inner
        .instant_btn
        .set_active(start_mode == TimerStartMode::Instant);
    inner.syncing_controls.set(false);
}

fn wire_toolbar_controls(inner: &Rc<TimerViewInner>) {
    for (mode, btn) in &inner.mode_buttons {
        let inner_weak = Rc::downgrade(inner);
        let m = *mode;
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing_controls.get() && inner_ref.current_mode.get() != m {
                    inner_ref.state.set_cube_mode(m);
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.hold_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing_controls.get() {
                    inner_ref.state.set_timer_start_mode(TimerStartMode::Hold);
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.instant_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing_controls.get() {
                    inner_ref
                        .state
                        .set_timer_start_mode(TimerStartMode::Instant);
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.next_scramble_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !matches!(
                    inner_ref.controller.borrow().phase(),
                    TimerPhase::Running { .. }
                ) {
                    generate_next_scramble(&inner_ref);
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.copy_scramble_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let text = inner_ref.current_scramble.borrow().clone();
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&text);
                let locale = inner_ref.locale.get();
                show_toast(
                    &inner_ref.toast_weak,
                    tr(locale, "已复制打乱公式", "Scramble copied"),
                );
            }
        });
    }
}

fn wire_pad_and_actions(inner: &Rc<TimerViewInner>) {
    let gesture = gtk4::GestureClick::new();
    gesture.set_button(gdk::BUTTON_PRIMARY);
    {
        let inner_weak = Rc::downgrade(inner);
        gesture.connect_pressed(move |_, _n_press, _x, _y| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref.pad_box.grab_focus();
            let now_ms = inner_ref.monotonic_ms();
            let action = inner_ref.controller.borrow_mut().on_pointer_pressed(now_ms);
            match action {
                KeyAction::SolveCompleted { elapsed_ms } => finalize_solve(&inner_ref, elapsed_ms),
                KeyAction::PhaseUpdated(_) => sync_timer_display_and_tick(&inner_ref),
                KeyAction::Ignored => {}
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        gesture.connect_released(move |_, _n_press, _x, _y| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let now_ms = inner_ref.monotonic_ms();
            let action = inner_ref
                .controller
                .borrow_mut()
                .on_pointer_released(now_ms);
            if let KeyAction::PhaseUpdated(_) = action {
                sync_timer_display_and_tick(&inner_ref);
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        gesture.connect_cancel(move |_, _| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                if inner_ref.controller.borrow_mut().clear_held_keys() {
                    cancel_tick_loop(&inner_ref);
                    sync_timer_display_and_tick(&inner_ref);
                }
            }
        });
    }
    inner.pad_box.add_controller(gesture);

    // Accessible Start / Stop button
    {
        let inner_weak = Rc::downgrade(inner);
        inner.action_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let now_ms = inner_ref.monotonic_ms();
            let action = inner_ref
                .controller
                .borrow_mut()
                .on_action_button_clicked(now_ms);
            match action {
                KeyAction::SolveCompleted { elapsed_ms } => finalize_solve(&inner_ref, elapsed_ms),
                KeyAction::PhaseUpdated(_) => sync_timer_display_and_tick(&inner_ref),
                KeyAction::Ignored => {}
            }
        });
    }

    // Reset display to 0.00 (Idle)
    {
        let inner_weak = Rc::downgrade(inner);
        inner.reset_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            cancel_tick_loop(&inner_ref);
            inner_ref.controller.borrow_mut().reset();
            inner_ref.latest_solve_id.set(None);
            sync_timer_display_and_tick(&inner_ref);
        });
    }

    // Quick +2 / DNF / Delete buttons for the latest solve
    {
        let inner_weak = Rc::downgrade(inner);
        inner.latest_plus2_btn.connect_toggled(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing_controls.get() {
                return;
            }
            if let Some(id) = latest_target_solve_id(&inner_ref) {
                toggle_solve_penalty_and_refresh(&inner_ref, id, SolvePenalty::Plus2);
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        inner.latest_dnf_btn.connect_toggled(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing_controls.get() {
                return;
            }
            if let Some(id) = latest_target_solve_id(&inner_ref) {
                toggle_solve_penalty_and_refresh(&inner_ref, id, SolvePenalty::Dnf);
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        inner.latest_delete_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if let Some(id) = latest_target_solve_id(&inner_ref) {
                delete_solve_and_refresh(&inner_ref, id);
            }
        });
    }
}

fn latest_target_solve_id(inner: &Rc<TimerViewInner>) -> Option<i64> {
    inner
        .latest_solve_id
        .get()
        .or_else(|| inner.solves_cache.borrow().first().and_then(|s| s.id))
}

fn ensure_tick_loop(inner: &Rc<TimerViewInner>) {
    if !inner.controller.borrow().needs_tick() || inner.tick_id.borrow().is_some() {
        return;
    }

    let inner_weak = Rc::downgrade(inner);
    let tick_id = inner.clock_label.add_tick_callback(move |_widget, _clock| {
        let Some(inner_ref) = inner_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !inner_ref.controller.borrow().needs_tick() {
            *inner_ref.tick_id.borrow_mut() = None;
            return glib::ControlFlow::Break;
        }

        let now_ms = inner_ref.monotonic_ms();
        let prev_phase = inner_ref.controller.borrow().phase();
        let phase = inner_ref.controller.borrow_mut().on_tick(now_ms);
        if !matches!(prev_phase, TimerPhase::Ready) && matches!(phase, TimerPhase::Ready) {
            play_sound_cue(SoundCue::TimerReady, inner_ref.state.config().sound_enabled);
        }
        update_clock_and_phase_ui(&inner_ref, phase, now_ms);

        if inner_ref.controller.borrow().needs_tick() {
            glib::ControlFlow::Continue
        } else {
            *inner_ref.tick_id.borrow_mut() = None;
            glib::ControlFlow::Break
        }
    });

    *inner.tick_id.borrow_mut() = Some(tick_id);
}

fn cancel_tick_loop(inner: &Rc<TimerViewInner>) {
    if let Some(id) = inner.tick_id.borrow_mut().take() {
        id.remove();
    }
}

fn sync_timer_display_and_tick(inner: &Rc<TimerViewInner>) {
    let now_ms = inner.monotonic_ms();
    let (phase, needs_tick) = {
        let ctrl = inner.controller.borrow();
        (ctrl.phase(), ctrl.needs_tick())
    };
    update_clock_and_phase_ui(inner, phase, now_ms);

    if needs_tick {
        ensure_tick_loop(inner);
    } else {
        cancel_tick_loop(inner);
    }
}

fn update_clock_and_phase_ui(inner: &Rc<TimerViewInner>, phase: TimerPhase, now_ms: u64) {
    let locale = inner.locale.get();
    let start_mode = inner.controller.borrow().start_mode();

    inner.pad_box.remove_css_class("sumo-timer-holding");
    inner.pad_box.remove_css_class("sumo-timer-ready");
    inner.pad_box.remove_css_class("sumo-timer-running");
    inner.hold_progress.remove_css_class("holding");
    inner.hold_progress.remove_css_class("ready");

    let mut is_running = false;
    match phase {
        TimerPhase::Idle => {
            inner.clock_label.set_text("0.00");
            inner.hold_progress.set_fraction(0.0);
            inner.status_pill.set_text(match start_mode {
                TimerStartMode::Hold => tr(locale, "就绪待命 · 长按 1.0s", "Idle · Hold 1.0s"),
                TimerStartMode::Instant => tr(locale, "就绪待命 · 轻按启停", "Idle · Instant Tap"),
            });
            inner.hint_label.set_text(match start_mode {
                TimerStartMode::Hold => tr(
                    locale,
                    "按住空格或长按计时区 1.0 秒变绿后松开开始计时，计时中按任意键停止",
                    "Hold Space or press the pad for 1.0s until green, release to start; press any key to stop",
                ),
                TimerStartMode::Instant => tr(
                    locale,
                    "按空格或点击计时区立即开始计时，再按任意键停止",
                    "Press Space or click the pad to start immediately; press any key to stop",
                ),
            });
        }
        TimerPhase::Holding { started_at_ms } => {
            let held_ms = now_ms.saturating_sub(started_at_ms);
            let frac = (held_ms as f64 / HOLD_THRESHOLD_MS as f64).clamp(0.0, 1.0);
            inner.pad_box.add_css_class("sumo-timer-holding");
            inner.hold_progress.add_css_class("holding");
            inner.hold_progress.set_fraction(frac);
            inner.clock_label.set_text("0.00");
            let msg = if locale == AppLocale::EnUs {
                format!("Holding... {:.2}s / 1.00s", held_ms as f64 / 1000.0)
            } else {
                format!("蓄力中... {:.2}s / 1.00s", held_ms as f64 / 1000.0)
            };
            inner.status_pill.set_text(&msg);
            inner.hint_label.set_text(tr(
                locale,
                "继续按住直至变绿（满 1.0 秒）",
                "Keep holding until green (1.0s)",
            ));
        }
        TimerPhase::Ready => {
            inner.pad_box.add_css_class("sumo-timer-ready");
            inner.hold_progress.add_css_class("ready");
            inner.hold_progress.set_fraction(1.0);
            inner.clock_label.set_text("0.00");
            inner.status_pill.set_text(tr(
                locale,
                "已就绪！松开立即开始",
                "Ready! Release to Start",
            ));
            inner.hint_label.set_text(tr(
                locale,
                "松开空格键或鼠标立即起表",
                "Release Space or pointer to begin",
            ));
        }
        TimerPhase::Running { started_at_ms } => {
            is_running = true;
            let elapsed = now_ms.saturating_sub(started_at_ms);
            inner.pad_box.add_css_class("sumo-timer-running");
            inner.hold_progress.set_fraction(0.0);
            inner
                .clock_label
                .set_text(&format_timer_ms(Some(elapsed), SolvePenalty::Ok));
            inner.status_pill.set_text(tr(locale, "计时中", "Running"));
            inner.hint_label.set_text(tr(
                locale,
                "按任意非修饰键或点击计时区停止",
                "Press any non-modifier key or click pad to stop",
            ));
        }
        TimerPhase::Stopped { elapsed_ms } => {
            inner.hold_progress.set_fraction(0.0);
            let penalty = inner
                .latest_solve_id
                .get()
                .and_then(|id| {
                    inner
                        .solves_cache
                        .borrow()
                        .iter()
                        .find(|s| s.id == Some(id))
                        .map(|s| s.penalty)
                })
                .unwrap_or(SolvePenalty::Ok);
            inner
                .clock_label
                .set_text(&format_timer_ms(Some(elapsed_ms), penalty));
            inner
                .status_pill
                .set_text(tr(locale, "本次完成", "Completed"));
            inner.hint_label.set_text(match start_mode {
                TimerStartMode::Hold => tr(
                    locale,
                    "按住空格 1.0 秒开始下一把，或在下方标记 +2 / DNF",
                    "Hold Space 1.0s for next solve, or toggle +2 / DNF below",
                ),
                TimerStartMode::Instant => tr(
                    locale,
                    "按空格开始下一把，或在下方标记 +2 / DNF",
                    "Press Space for next solve, or toggle +2 / DNF below",
                ),
            });
        }
    }

    // Update accessible Start / Stop button appearance & sensitivity
    inner.action_btn.remove_css_class("sumo-btn-primary");
    inner.action_btn.remove_css_class("sumo-btn-danger");
    if is_running {
        inner.action_btn.add_css_class("sumo-btn-danger");
        inner
            .action_btn
            .set_label(tr(locale, "停止计时", "Stop Timer"));
    } else {
        inner.action_btn.add_css_class("sumo-btn-primary");
        inner
            .action_btn
            .set_label(tr(locale, "开始计时", "Start Timer"));
    }
    let locked = matches!(phase, TimerPhase::Holding { .. } | TimerPhase::Ready);
    inner.action_btn.set_sensitive(!locked);
    inner
        .reset_btn
        .set_sensitive(!is_running && !locked && !matches!(phase, TimerPhase::Idle));
    inner
        .next_scramble_btn
        .set_sensitive(!is_running && !locked);
    for (_, btn) in &inner.mode_buttons {
        btn.set_sensitive(!is_running && !locked);
    }
    inner.hold_btn.set_sensitive(!is_running && !locked);
    inner.instant_btn.set_sensitive(!is_running && !locked);
    sync_latest_solve_controls(inner);
}

fn finalize_solve(inner: &Rc<TimerViewInner>, elapsed_ms: u64) {
    cancel_tick_loop(inner);

    let mode = inner.current_mode.get();
    let locale = inner.locale.get();
    let scramble = inner.current_scramble.borrow().clone();

    let new_solve = SolveRecord {
        id: None,
        cube_mode: mode,
        time_ms: elapsed_ms,
        penalty: SolvePenalty::Ok,
        scramble,
        solution: None,
        source: Some(SolveSource::Manual),
        created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    };

    let (prev_solves, add_res) = {
        let mut guard = inner.state.borrow_mut();
        let prev = guard.storage.list_timer_solves(mode).unwrap_or_default();
        let res = guard.storage.add_timer_solve(&new_solve);
        (prev, res)
    };

    let sound_enabled = inner.state.config().sound_enabled;
    match add_res {
        Ok(new_id) => {
            inner.latest_solve_id.set(Some(new_id));
            if is_new_personal_best(&prev_solves, &new_solve) {
                play_sound_cue(SoundCue::RecordFanfare, sound_enabled);
                let formatted = format_timer_ms(Some(elapsed_ms), SolvePenalty::Ok);
                let toast_msg = if locale == AppLocale::EnUs {
                    format!("New Personal Best! {formatted} ({})", mode.as_str())
                } else {
                    format!("新个人最佳 PB！{formatted} ({})", mode.as_str())
                };
                show_toast(&inner.toast_weak, &toast_msg);
            } else {
                play_sound_cue(SoundCue::TimerStop, sound_enabled);
            }
        }
        Err(err) => {
            play_sound_cue(SoundCue::TimerStop, sound_enabled);
            show_toast(&inner.toast_weak, &err.to_string());
        }
    }

    generate_next_scramble(inner);
    reload_solves_and_ui(inner);
    sync_timer_display_and_tick(inner);
    notify_timer_mutated(inner);
}

fn toggle_solve_penalty_and_refresh(
    inner: &Rc<TimerViewInner>,
    solve_id: i64,
    target_penalty: SolvePenalty,
) {
    let current_penalty = inner
        .solves_cache
        .borrow()
        .iter()
        .find(|s| s.id == Some(solve_id))
        .map(|s| s.penalty)
        .unwrap_or(SolvePenalty::Ok);
    let next_penalty = toggle_solve_penalty(current_penalty, target_penalty);

    let res = inner
        .state
        .borrow_mut()
        .storage
        .update_timer_solve_penalty(solve_id, next_penalty);

    if let Err(err) = res {
        show_toast(&inner.toast_weak, &err.to_string());
        return;
    }

    reload_solves_and_ui(inner);
    if inner.latest_solve_id.get() == Some(solve_id)
        && matches!(
            inner.controller.borrow().phase(),
            TimerPhase::Stopped { .. }
        )
    {
        sync_timer_display_and_tick(inner);
    }
    notify_timer_mutated(inner);
}

fn delete_solve_and_refresh(inner: &Rc<TimerViewInner>, solve_id: i64) {
    let res = inner
        .state
        .borrow_mut()
        .storage
        .delete_timer_solve(solve_id);

    if let Err(err) = res {
        show_toast(&inner.toast_weak, &err.to_string());
        return;
    }

    if inner.latest_solve_id.get() == Some(solve_id) {
        inner.latest_solve_id.set(None);
        if matches!(
            inner.controller.borrow().phase(),
            TimerPhase::Stopped { .. }
        ) {
            inner.controller.borrow_mut().reset();
        }
    }

    reload_solves_and_ui(inner);
    sync_timer_display_and_tick(inner);
    notify_timer_mutated(inner);
}

fn notify_timer_mutated(inner: &Rc<TimerViewInner>) {
    inner.self_mutating.set(true);
    inner.state.notify(StateEvent::TimerMutated);
    inner.self_mutating.set(false);
}

fn reload_solves_and_ui(inner: &Rc<TimerViewInner>) {
    let mode = inner.current_mode.get();
    let locale = inner.locale.get();
    let solves = inner
        .state
        .borrow()
        .storage
        .list_timer_solves(mode)
        .unwrap_or_default();

    let stats = compute_timer_stats(&solves);
    let formatted = format_stat_summary(&stats);
    inner.stat_count_val.set_text(&formatted.count);
    inner.stat_best_val.set_text(&formatted.best);
    inner.stat_ao5_val.set_text(&formatted.ao5);
    inner.stat_ao12_val.set_text(&formatted.ao12);
    inner.stat_mean_val.set_text(&formatted.mean);

    let today_count = count_today_solves(&solves, Local::now().date_naive());
    let today_template = sumo_core::t("timer.todayCount", locale);
    inner
        .today_pill
        .set_text(&today_template.replace("{n}", &today_count.to_string()));

    inner.history_count_pill.set_text(&solves.len().to_string());

    // Populate history ListBox
    inner.syncing_controls.set(true);
    while let Some(child) = inner.history_list.first_child() {
        inner.history_list.remove(&child);
    }

    if solves.is_empty() {
        inner.history_stack.set_visible_child_name("empty");
    } else {
        let total = solves.len();
        for (idx, solve) in solves.iter().take(STATS_CARD_COUNT_LIMIT).enumerate() {
            let solve_num = total - idx;
            let row = build_history_row(inner, solve, solve_num, locale);
            inner.history_list.append(&row);
        }
        inner.history_stack.set_visible_child_name("list");
    }

    *inner.solves_cache.borrow_mut() = solves;
    inner.syncing_controls.set(false);
    sync_latest_solve_controls(inner);
}

fn sync_latest_solve_controls(inner: &Rc<TimerViewInner>) {
    inner.syncing_controls.set(true);
    let target_penalty = latest_target_solve_id(inner).and_then(|id| {
        inner
            .solves_cache
            .borrow()
            .iter()
            .find(|s| s.id == Some(id))
            .map(|s| s.penalty)
    });
    let is_running = matches!(
        inner.controller.borrow().phase(),
        TimerPhase::Running { .. } | TimerPhase::Holding { .. } | TimerPhase::Ready
    );

    if let Some(penalty) = target_penalty {
        let enabled = !is_running;
        inner.latest_plus2_btn.set_sensitive(enabled);
        inner.latest_dnf_btn.set_sensitive(enabled);
        inner.latest_delete_btn.set_sensitive(enabled);
        inner
            .latest_plus2_btn
            .set_active(penalty == SolvePenalty::Plus2);
        inner
            .latest_dnf_btn
            .set_active(penalty == SolvePenalty::Dnf);
    } else {
        inner.latest_plus2_btn.set_sensitive(false);
        inner.latest_dnf_btn.set_sensitive(false);
        inner.latest_delete_btn.set_sensitive(false);
        inner.latest_plus2_btn.set_active(false);
        inner.latest_dnf_btn.set_active(false);
    }
    inner.syncing_controls.set(false);
}

fn build_history_row(
    inner: &Rc<TimerViewInner>,
    solve: &SolveRecord,
    solve_num: usize,
    locale: AppLocale,
) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    container.set_margin_top(6);
    container.set_margin_bottom(6);
    container.set_margin_start(10);
    container.set_margin_end(10);

    let index_lbl = gtk4::Label::new(Some(&format!("#{solve_num}")));
    index_lbl.add_css_class("sumo-muted");
    index_lbl.add_css_class("caption");
    index_lbl.set_width_chars(4);
    index_lbl.set_xalign(0.0);
    container.append(&index_lbl);

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    info_col.set_hexpand(true);

    let time_text = format_timer_ms(Some(solve.time_ms), solve.penalty);
    let time_lbl = gtk4::Label::new(Some(&time_text));
    time_lbl.add_css_class("sumo-timer-history-time");
    if solve.penalty == SolvePenalty::Dnf {
        time_lbl.add_css_class("sumo-validation-err");
    }
    time_lbl.set_xalign(0.0);
    info_col.append(&time_lbl);

    let ts_str = format_solve_timestamp(&solve.created_at);
    let sub_text = if solve.scramble.trim().is_empty() {
        ts_str
    } else {
        format!("{ts_str} · {}", solve.scramble.trim())
    };
    let sub_lbl = gtk4::Label::new(Some(&sub_text));
    sub_lbl.add_css_class("sumo-muted");
    sub_lbl.add_css_class("caption");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    if !solve.scramble.trim().is_empty() {
        sub_lbl.set_tooltip_text(Some(solve.scramble.trim()));
    }
    info_col.append(&sub_lbl);

    container.append(&info_col);

    if is_solve_ai_analyzable(solve) {
        let ai_btn = gtk4::Button::with_label(tr(locale, "AI 复盘", "AI"));
        ai_btn.add_css_class("sumo-btn-ghost");
        ai_btn.add_css_class("sumo-mini-btn");
        ai_btn.set_tooltip_text(Some(tr(
            locale,
            "打开 AI L1–L3 复盘分析",
            "Open AI L1–L3 Solve Coach",
        )));
        let inner_weak = Rc::downgrade(inner);
        let solve_clone = solve.clone();
        ai_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let ai_cfg = inner_ref.state.config().ai;
            let Some(input) = solve_record_to_analysis_input(&solve_clone, solve_num, &ai_cfg)
            else {
                return;
            };
            let cb_opt = inner_ref.on_open_ai_report.borrow().clone();
            if let Some(cb) = cb_opt {
                cb(input);
            } else if let (Some(win), Some(overlay)) = (
                inner_ref
                    .root_weak
                    .upgrade()
                    .and_then(|r| r.root())
                    .and_then(|root| root.downcast::<adw::ApplicationWindow>().ok()),
                inner_ref.toast_weak.upgrade(),
            ) {
                open_ai_report_dialog(&win, &overlay, inner_ref.state.clone(), input);
            }
        });
        container.append(&ai_btn);
    }

    if let Some(solve_id) = solve.id {
        let plus2_btn = gtk4::ToggleButton::with_label("+2");
        plus2_btn.add_css_class("sumo-btn-ghost");
        plus2_btn.add_css_class("sumo-timer-penalty-btn");
        plus2_btn.add_css_class("sumo-timer-penalty-plus2");
        plus2_btn.set_active(solve.penalty == SolvePenalty::Plus2);
        {
            let inner_weak = Rc::downgrade(inner);
            plus2_btn.connect_toggled(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    if !inner_ref.syncing_controls.get() {
                        toggle_solve_penalty_and_refresh(&inner_ref, solve_id, SolvePenalty::Plus2);
                    }
                }
            });
        }
        container.append(&plus2_btn);

        let dnf_btn = gtk4::ToggleButton::with_label("DNF");
        dnf_btn.add_css_class("sumo-btn-ghost");
        dnf_btn.add_css_class("sumo-timer-penalty-btn");
        dnf_btn.add_css_class("sumo-timer-penalty-dnf");
        dnf_btn.set_active(solve.penalty == SolvePenalty::Dnf);
        {
            let inner_weak = Rc::downgrade(inner);
            dnf_btn.connect_toggled(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    if !inner_ref.syncing_controls.get() {
                        toggle_solve_penalty_and_refresh(&inner_ref, solve_id, SolvePenalty::Dnf);
                    }
                }
            });
        }
        container.append(&dnf_btn);

        let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        del_btn.add_css_class("sumo-btn-ghost");
        del_btn.add_css_class("sumo-mini-btn");
        del_btn.set_tooltip_text(Some(sumo_core::t("common.delete", locale)));
        {
            let inner_weak = Rc::downgrade(inner);
            del_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    delete_solve_and_refresh(&inner_ref, solve_id);
                }
            });
        }
        container.append(&del_btn);
    }

    row.set_child(Some(&container));
    row
}

fn apply_localized_labels(inner: &Rc<TimerViewInner>) {
    let locale = inner.locale.get();

    inner
        .hold_btn
        .set_label(sumo_core::t("timer.holdMode", locale));
    inner
        .instant_btn
        .set_label(sumo_core::t("timer.instantMode", locale));
    inner
        .scramble_title_lbl
        .set_text(sumo_core::t("timer.scrambleLabel", locale));

    clear_box_children_button(&inner.next_scramble_btn);
    let next_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let next_icon = gtk4::Image::from_icon_name("view-refresh-symbolic");
    let next_lbl = gtk4::Label::new(Some(sumo_core::t("timer.newScramble", locale)));
    next_box.append(&next_icon);
    next_box.append(&next_lbl);
    inner.next_scramble_btn.set_child(Some(&next_box));

    inner
        .copy_scramble_btn
        .set_tooltip_text(Some(sumo_core::t("common.copy", locale)));
    inner
        .reset_btn
        .set_label(sumo_core::t("common.reset", locale));
    inner
        .latest_delete_btn
        .set_tooltip_text(Some(sumo_core::t("common.delete", locale)));

    inner.stat_count_title.set_text(tr(locale, "次数", "Count"));
    inner
        .stat_best_title
        .set_text(sumo_core::t("timer.best", locale));
    inner.stat_ao5_title.set_text("Ao5");
    inner.stat_ao12_title.set_text("Ao12");
    inner
        .stat_mean_title
        .set_text(sumo_core::t("timer.mean", locale));

    inner
        .history_title_lbl
        .set_text(sumo_core::t("timer.history", locale));
    inner
        .history_empty_lbl
        .set_text(sumo_core::t("timer.empty", locale));
}

fn clear_box_children_button(btn: &gtk4::Button) {
    if let Some(child) = btn.child() {
        if let Ok(bx) = child.downcast::<gtk4::Box>() {
            clear_box_children(&bx);
        }
    }
    btn.set_child(gtk4::Widget::NONE);
}
