//! CubeBridge smart-cube workbench (`SmartCubeView`): BlueZ BLE discovery & GATT streaming,
//! virtual cube keypad, 3D + 54-sticker 2D sync, WCA world-record replay, and LAN phone gyro.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{SecondsFormat, Utc};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use sumo_core::analyzer::SolveAnalysisInput;
use sumo_core::cube::moves::FormulaError;
use sumo_core::timer::{format_timer_ms, generate_scramble};
use sumo_core::{
    load_world_records, validate_formula, AppLocale, CubeColorPalette, CubeMode, CubeState, Quat,
    SolvePenalty, SolveRecord, SolveSource, WorldRecordPreset,
};
use sumo_gl::MaglevSceneState;
use sumo_services::audio::{play_sound_cue, SoundCue};
use sumo_services::ble::protocols::{parse_mac_address, SmartCubeBrandId};
use sumo_services::ble::{
    check_linux_bluetooth_status, connect_ble_device, connect_virtual_cube, scan_ble_cubes,
    BluetoothAdapterStatus, ScannedCubeDevice, SmartCubeConnectionHandle, SmartCubeEvent,
};
use sumo_services::phone_gyro::{
    compute_latency_metrics, generate_qr_svg, GyroProtocol, PhoneGyroBridgeInfo, PhoneGyroError,
    PhoneGyroPacket, PhoneGyroServer,
};

use crate::app_state::{AppState, StateEvent};
use crate::config::AiSettingsConfig;
use crate::runtime::shared_runtime;
use crate::ui::ai_report_dialog::open_ai_report_dialog;
use crate::ui::cube2d_net::Cube2DNet;
use crate::ui::cube3d_widget::Cube3dWidget;
use crate::ui::dialogs::{show_toast, tr};
use crate::ui::timer_view::is_new_personal_best;
use crate::ui::video_export_dialog::{open_video_export_dialog, VideoExportJob};

const QUICK_MOVES: [&str; 12] = [
    "R", "R'", "U", "U'", "F", "F'", "L", "L'", "D", "D'", "B", "B'",
];
const MAX_GYRO_HISTORY: usize = 32;
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(350);

/// Completed smart-cube or virtual-cube solve captured with per-move timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedSmartSolve {
    pub scramble: String,
    pub solution: String,
    pub duration_ms: u64,
    pub move_timestamps_ms: Vec<u64>,
}

impl CompletedSmartSolve {
    /// Converts this completed solve into a persistent [`SolveRecord`] tagged [`SolveSource::SmartCube`].
    pub fn to_solve_record(&self) -> SolveRecord {
        SolveRecord {
            id: None,
            cube_mode: CubeMode::Cube3x3,
            time_ms: self.duration_ms,
            penalty: SolvePenalty::Ok,
            scramble: self.scramble.clone(),
            solution: Some(self.solution.clone()),
            source: Some(SolveSource::SmartCube),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        }
    }
}

/// Result of feeding one move notation event into [`SmartCubeSessionController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveRecordOutcome {
    Applied,
    Ignored,
    Solved(CompletedSmartSolve),
}

/// Payload handed to the offline video export dialog hook (Task 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartCubeVideoRequest {
    pub title: String,
    pub subtitle: String,
    pub date_label: String,
    pub scramble: String,
    pub inspection: Option<String>,
    pub solution: String,
    pub solve_duration_ms: u64,
    pub palette: CubeColorPalette,
}

/// Pure, headless state machine tracking smart-cube moves, timestamps, WCA scrambles, and WR presets.
#[derive(Debug, Clone)]
pub struct SmartCubeSessionController {
    cube_state: CubeState,
    scramble: String,
    moves: Vec<String>,
    move_timestamps_ms: Vec<u64>,
    solve_started_at_ms: Option<u64>,
    armed_for_solve: bool,
    last_completed: Option<CompletedSmartSolve>,
    saved_current_solve: bool,
    active_wr: Option<WorldRecordPreset>,
}

impl Default for SmartCubeSessionController {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartCubeSessionController {
    /// Creates an idle solved 3×3 smart-cube session controller.
    pub fn new() -> Self {
        Self {
            cube_state: CubeState::solved(CubeMode::Cube3x3),
            scramble: String::new(),
            moves: Vec::new(),
            move_timestamps_ms: Vec::new(),
            solve_started_at_ms: None,
            armed_for_solve: false,
            last_completed: None,
            saved_current_solve: false,
            active_wr: None,
        }
    }

    /// Current discrete 3×3 cube state.
    pub fn cube_state(&self) -> &CubeState {
        &self.cube_state
    }

    /// Active WCA scramble or WR scramble string.
    pub fn scramble(&self) -> &str {
        &self.scramble
    }

    /// Canonical move tokens applied since the last scramble/reset.
    pub fn moves(&self) -> &[String] {
        &self.moves
    }

    /// Relative per-move timestamps in milliseconds starting from `0` at the first move.
    pub fn move_timestamps_ms(&self) -> &[u64] {
        &self.move_timestamps_ms
    }

    /// Currently loaded World Record preset, if any.
    pub fn active_wr(&self) -> Option<&WorldRecordPreset> {
        self.active_wr.as_ref()
    }

    /// Latest solve completed after an active scramble.
    pub fn last_completed(&self) -> Option<&CompletedSmartSolve> {
        self.last_completed.as_ref()
    }

    /// Returns `true` when the controller is waiting for the scrambled cube to reach solved state.
    pub const fn is_armed_for_solve(&self) -> bool {
        self.armed_for_solve
    }

    /// Returns `true` after the latest completed solve has been saved to SQLite history.
    pub const fn is_saved(&self) -> bool {
        self.saved_current_solve
    }

    /// Marks the latest completed solve as saved to prevent duplicate history entries.
    pub fn mark_saved(&mut self) {
        self.saved_current_solve = true;
    }

    /// Resets to a solved 3×3 cube and applies `scramble`, arming solve-completion detection.
    pub fn apply_scramble(&mut self, scramble: &str) -> Result<(), FormulaError> {
        let validated = validate_formula(scramble, CubeMode::Cube3x3)?;
        let mut next = CubeState::solved(CubeMode::Cube3x3);
        next.apply_formula(&validated.formatted)?;

        self.cube_state = next;
        self.scramble = validated.formatted;
        self.moves.clear();
        self.move_timestamps_ms.clear();
        self.solve_started_at_ms = None;
        self.armed_for_solve = !self.cube_state.is_solved();
        self.last_completed = None;
        self.saved_current_solve = false;
        self.active_wr = None;
        Ok(())
    }

    /// Loads a [`WorldRecordPreset`] by applying its scramble + inspection to a fresh 3×3 cube.
    pub fn load_world_record(&mut self, wr: &WorldRecordPreset) -> CubeState {
        let mut init = CubeState::solved(CubeMode::Cube3x3);
        if !wr.scramble.trim().is_empty() {
            let _ = init.apply_formula(&wr.scramble);
        }
        if !wr.inspection.trim().is_empty() {
            let _ = init.apply_formula(&wr.inspection);
        }
        self.cube_state = init.clone();
        self.scramble = wr.scramble.clone();
        self.moves.clear();
        self.move_timestamps_ms.clear();
        self.solve_started_at_ms = None;
        self.armed_for_solve = false;
        self.last_completed = None;
        self.saved_current_solve = false;
        self.active_wr = Some(wr.clone());
        init
    }

    /// Records a single move notation with an absolute millisecond timestamp.
    pub fn record_move(&mut self, notation: &str, timestamp_ms: u64) -> MoveRecordOutcome {
        let trimmed = notation.trim();
        if trimmed.is_empty() {
            return MoveRecordOutcome::Ignored;
        }
        let Ok(validated) = validate_formula(trimmed, CubeMode::Cube3x3) else {
            return MoveRecordOutcome::Ignored;
        };
        let [single] = validated.tokens.as_slice() else {
            return MoveRecordOutcome::Ignored;
        };
        if self.active_wr.is_some() {
            let mut probe = CubeState::solved(CubeMode::Cube3x3);
            if probe.apply_move(single).is_err() {
                return MoveRecordOutcome::Ignored;
            }
            self.reset();
            self.cube_state = probe;
        } else if self.cube_state.apply_move(single).is_err() {
            return MoveRecordOutcome::Ignored;
        }
        let start_ms = *self.solve_started_at_ms.get_or_insert(timestamp_ms);
        let rel_ms = timestamp_ms.saturating_sub(start_ms);
        self.moves.push(single.clone());
        self.move_timestamps_ms.push(rel_ms);

        if self.armed_for_solve && self.cube_state.is_solved() && self.last_completed.is_none() {
            self.armed_for_solve = false;
            self.saved_current_solve = false;
            let completed = CompletedSmartSolve {
                scramble: self.scramble.clone(),
                solution: self.moves.join(" "),
                duration_ms: rel_ms,
                move_timestamps_ms: self.move_timestamps_ms.clone(),
            };
            self.last_completed = Some(completed.clone());
            MoveRecordOutcome::Solved(completed)
        } else {
            MoveRecordOutcome::Applied
        }
    }

    /// Resets the cube to solved and clears scramble, move log, and timestamps.
    pub fn reset(&mut self) {
        self.cube_state = CubeState::solved(CubeMode::Cube3x3);
        self.scramble.clear();
        self.moves.clear();
        self.move_timestamps_ms.clear();
        self.solve_started_at_ms = None;
        self.armed_for_solve = false;
        self.last_completed = None;
        self.saved_current_solve = false;
        self.active_wr = None;
    }

    /// Builds a [`SolveAnalysisInput`] for the active WR preset, completed solve, or live move log.
    pub fn build_analysis_input(
        &self,
        default_title: &str,
        ai_cfg: &AiSettingsConfig,
    ) -> Option<SolveAnalysisInput> {
        let custom_pause = Some(ai_cfg.custom_pause_threshold_ms);
        if let Some(wr) = &self.active_wr {
            return Some(SolveAnalysisInput {
                title: wr.title.clone(),
                scramble: wr.scramble.clone(),
                inspection: (!wr.inspection.trim().is_empty()).then(|| wr.inspection.clone()),
                solution: wr.solution.clone(),
                total_duration_ms: wr.time_ms,
                move_timestamps_ms: None,
                pause_threshold_mode: ai_cfg.pause_threshold_mode,
                custom_pause_threshold_ms: custom_pause,
            });
        }
        if let Some(done) = &self.last_completed {
            return Some(SolveAnalysisInput {
                title: default_title.to_string(),
                scramble: done.scramble.clone(),
                inspection: None,
                solution: done.solution.clone(),
                total_duration_ms: done.duration_ms,
                move_timestamps_ms: Some(done.move_timestamps_ms.clone()),
                pause_threshold_mode: ai_cfg.pause_threshold_mode,
                custom_pause_threshold_ms: custom_pause,
            });
        }
        if !self.moves.is_empty() {
            let duration = self.move_timestamps_ms.last().copied().unwrap_or(0);
            return Some(SolveAnalysisInput {
                title: default_title.to_string(),
                scramble: self.scramble.clone(),
                inspection: None,
                solution: self.moves.join(" "),
                total_duration_ms: duration,
                move_timestamps_ms: Some(self.move_timestamps_ms.clone()),
                pause_threshold_mode: ai_cfg.pause_threshold_mode,
                custom_pause_threshold_ms: custom_pause,
            });
        }
        None
    }

    /// Builds a [`SmartCubeVideoRequest`] for the active WR preset, completed solve, or live sequence.
    pub fn build_video_request(
        &self,
        default_title: &str,
        subtitle: &str,
        date_label: &str,
        palette: CubeColorPalette,
    ) -> Option<SmartCubeVideoRequest> {
        if let Some(wr) = &self.active_wr {
            return Some(SmartCubeVideoRequest {
                title: wr.title.clone(),
                subtitle: format!("{} · {}", wr.competition, wr.holder),
                date_label: wr.date.clone(),
                scramble: wr.scramble.clone(),
                inspection: (!wr.inspection.trim().is_empty()).then(|| wr.inspection.clone()),
                solution: wr.solution.clone(),
                solve_duration_ms: wr.time_ms,
                palette,
            });
        }
        if let Some(done) = &self.last_completed {
            return Some(SmartCubeVideoRequest {
                title: default_title.to_string(),
                subtitle: subtitle.to_string(),
                date_label: date_label.to_string(),
                scramble: done.scramble.clone(),
                inspection: None,
                solution: done.solution.clone(),
                solve_duration_ms: done.duration_ms,
                palette,
            });
        }
        if !self.moves.is_empty() {
            let duration = self.move_timestamps_ms.last().copied().unwrap_or(0);
            return Some(SmartCubeVideoRequest {
                title: default_title.to_string(),
                subtitle: subtitle.to_string(),
                date_label: date_label.to_string(),
                scramble: self.scramble.clone(),
                inspection: None,
                solution: self.moves.join(" "),
                solve_duration_ms: duration,
                palette,
            });
        }
        None
    }
}

type VideoExportCallback = Rc<dyn Fn(SmartCubeVideoRequest)>;
type AiReportCallback = Rc<dyn Fn(SolveAnalysisInput)>;

/// Async server lifecycle operations coordinated by [`PhoneGyroCoordinator`].
pub trait GyroServerOps: Send + 'static {
    /// Starts the gyroscope bridge and returns its binding metadata.
    fn start_server(
        &mut self,
        tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> impl Future<Output = Result<PhoneGyroBridgeInfo, PhoneGyroError>> + Send;

    /// Stops the gyroscope bridge and returns the stopped status snapshot.
    fn stop_server(&mut self) -> impl Future<Output = PhoneGyroBridgeInfo> + Send;
}

impl GyroServerOps for PhoneGyroServer {
    fn start_server(
        &mut self,
        tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> impl Future<Output = Result<PhoneGyroBridgeInfo, PhoneGyroError>> + Send {
        self.start(tx)
    }

    fn stop_server(&mut self) -> impl Future<Output = PhoneGyroBridgeInfo> + Send {
        self.stop()
    }
}

/// Generation-guarded async coordinator preventing out-of-order `start` / `stop` races.
pub struct PhoneGyroCoordinator<S = PhoneGyroServer> {
    server: Arc<tokio::sync::Mutex<S>>,
    op_gen: Arc<AtomicU64>,
}

impl<S> Clone for PhoneGyroCoordinator<S> {
    fn clone(&self) -> Self {
        Self {
            server: Arc::clone(&self.server),
            op_gen: Arc::clone(&self.op_gen),
        }
    }
}

impl<S: GyroServerOps> PhoneGyroCoordinator<S> {
    /// Wraps `server` with an atomic operation generation counter initialized to `0`.
    pub fn new(server: S) -> Self {
        Self {
            server: Arc::new(tokio::sync::Mutex::new(server)),
            op_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Advances and returns the next monotonically increasing operation generation.
    pub fn next_gen(&self) -> u64 {
        self.op_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Returns the latest operation generation.
    pub fn current_gen(&self) -> u64 {
        self.op_gen.load(Ordering::SeqCst)
    }

    /// Starts the server under `my_gen`, checking generation before `start` and before releasing
    /// the mutex after `start` (stopping immediately inside the lock if superseded).
    pub async fn start_for_gen(
        &self,
        my_gen: u64,
        tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> Result<Option<PhoneGyroBridgeInfo>, PhoneGyroError> {
        let mut guard = self.server.lock().await;
        if self.op_gen.load(Ordering::SeqCst) != my_gen {
            return Ok(None);
        }
        match guard.start_server(tx).await {
            Ok(info) => {
                if self.op_gen.load(Ordering::SeqCst) != my_gen {
                    let _ = guard.stop_server().await;
                    return Ok(None);
                }
                Ok(Some(info))
            }
            Err(err) => {
                if self.op_gen.load(Ordering::SeqCst) != my_gen {
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Stops the server under `my_gen` only if no newer generation has superseded it.
    pub async fn stop_for_gen(&self, my_gen: u64) -> bool {
        let mut guard = self.server.lock().await;
        if self.op_gen.load(Ordering::SeqCst) != my_gen {
            return false;
        }
        let _ = guard.stop_server().await;
        true
    }

    /// Inspects the inner server state in deterministic unit tests.
    pub async fn lock_server(&self) -> tokio::sync::MutexGuard<'_, S> {
        self.server.lock().await
    }
}

struct SmartCubeInner {
    state: AppState,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    locale: Cell<AppLocale>,
    active: Cell<bool>,
    probed_bt_once: Cell<bool>,

    session: RefCell<SmartCubeSessionController>,
    cube3d: Cube3dWidget,
    cube2d: Cube2DNet,

    ble_handle: RefCell<Option<SmartCubeConnectionHandle>>,
    ble_gen: Cell<u64>,
    scanning_ble: Cell<bool>,
    latest_bt_status: RefCell<Option<BluetoothAdapterStatus>>,
    scanned_devices: RefCell<Vec<ScannedCubeDevice>>,

    gyro_coord: PhoneGyroCoordinator<PhoneGyroServer>,
    gyro_rx: RefCell<Option<async_channel::Receiver<PhoneGyroPacket>>>,
    gyro_starting: Cell<bool>,
    gyro_running: Cell<bool>,
    gyro_info: RefCell<PhoneGyroBridgeInfo>,
    gyro_rtts: RefCell<VecDeque<f64>>,
    gyro_timestamps: RefCell<VecDeque<u64>>,
    last_raw_quat: Cell<Option<Quat>>,
    calib_ref_quat: Cell<Option<Quat>>,

    selected_wr_idx: Cell<usize>,
    on_open_video_export: RefCell<Option<VideoExportCallback>>,
    on_open_ai_report: RefCell<Option<AiReportCallback>>,

    // Header & BLE widgets
    bt_diag_label: gtk4::Label,
    bt_diag_icon: gtk4::Image,
    diag_btn: gtk4::Button,
    scan_btn: gtk4::Button,
    mac_entry: gtk4::Entry,
    virtual_btn: gtk4::Button,
    disconnect_btn: gtk4::Button,
    conn_pill: gtk4::Label,
    battery_pill: gtk4::Label,
    scan_revealer: gtk4::Revealer,
    scan_hdr_lbl: gtk4::Label,
    scan_list: gtk4::ListBox,
    scan_dismiss_btn: gtk4::Button,

    // Stage widgets
    stage_title_lbl: gtk4::Label,
    solve_status_pill: gtk4::Label,
    calibrate_btn: gtk4::Button,
    net_title_lbl: gtk4::Label,

    // Right stack & Live tab
    right_stack: gtk4::Stack,
    live_title_lbl: gtk4::Label,
    live_clock_lbl: gtk4::Label,
    live_moves_pill: gtk4::Label,
    live_scramble_lbl: gtk4::Label,
    scramble_btn: gtk4::Button,
    reset_btn: gtk4::Button,
    keypad_title_lbl: gtk4::Label,
    move_log_lbl: gtk4::Label,
    save_solve_btn: gtk4::Button,
    live_ai_btn: gtk4::Button,
    live_export_btn: gtk4::Button,

    // World Records tab
    wr_list: gtk4::ListBox,
    wr_title_lbl: gtk4::Label,
    wr_meta_lbl: gtk4::Label,
    wr_summary_lbl: gtk4::Label,
    wr_scramble_lbl: gtk4::Label,
    wr_solution_lbl: gtk4::Label,
    wr_play_btn: gtk4::Button,
    wr_ai_btn: gtk4::Button,
    wr_export_btn: gtk4::Button,

    // Phone Gyro tab
    phone_toggle_btn: gtk4::Button,
    phone_status_pill: gtk4::Label,
    phone_hint_lbl: gtk4::Label,
    phone_qr_box: gtk4::Box,
    phone_qr_picture: gtk4::Picture,
    phone_url_lbl: gtk4::Label,
    phone_copy_url_btn: gtk4::Button,
    phone_adb_lbl: gtk4::Label,
    phone_copy_adb_btn: gtk4::Button,
    phone_cal_btn: gtk4::Button,
    telemetry_yaw_val: gtk4::Label,
    telemetry_pitch_val: gtk4::Label,
    telemetry_roll_val: gtk4::Label,
    telemetry_rtt_val: gtk4::Label,
    telemetry_jitter_val: gtk4::Label,
    telemetry_hz_val: gtk4::Label,
}

/// Smart Cube Studio page mounted in `MainWindow`'s `"smart"` `adw::ViewStack` tab.
#[derive(Clone)]
pub struct SmartCubeView {
    root: gtk4::Box,
    inner: Rc<SmartCubeInner>,
}

impl SmartCubeView {
    /// Builds the Smart Cube Studio wired to `state`, `window`, and `toast_overlay`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
    ) -> Self {
        let cfg = state.config();
        let locale = cfg.locale;
        let palette = state.palette();

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.add_css_class("sumo-canvas");
        root.set_hexpand(true);
        root.set_vexpand(true);

        // Top Connection & Diagnostics Toolbar
        let top_bar = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        top_bar.add_css_class("sumo-smart-toolbar");

        let controls_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let scan_btn = gtk4::Button::new();
        scan_btn.add_css_class("sumo-btn-primary");
        controls_row.append(&scan_btn);

        let mac_entry = gtk4::Entry::new();
        mac_entry.set_width_chars(16);
        mac_entry.set_max_width_chars(20);
        controls_row.append(&mac_entry);

        let virtual_btn = gtk4::Button::new();
        virtual_btn.add_css_class("sumo-btn-ghost");
        controls_row.append(&virtual_btn);

        let disconnect_btn = gtk4::Button::new();
        disconnect_btn.add_css_class("sumo-btn-danger");
        disconnect_btn.set_sensitive(false);
        controls_row.append(&disconnect_btn);

        let bar_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        bar_spacer.set_hexpand(true);
        controls_row.append(&bar_spacer);

        let conn_pill = gtk4::Label::new(None);
        conn_pill.add_css_class("sumo-pill");
        controls_row.append(&conn_pill);

        let battery_pill = gtk4::Label::new(None);
        battery_pill.add_css_class("sumo-pill");
        battery_pill.set_visible(false);
        controls_row.append(&battery_pill);

        top_bar.append(&controls_row);

        // Bluetooth diagnostics strip
        let diag_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        diag_row.add_css_class("sumo-smart-diag-bar");

        let bt_diag_icon = gtk4::Image::from_icon_name("bluetooth-symbolic");
        bt_diag_icon.add_css_class("sumo-muted");
        diag_row.append(&bt_diag_icon);

        let bt_diag_label = gtk4::Label::new(Some(tr(
            locale,
            "进入智能魔方工作台后自动检测 Linux 蓝牙适配器状态",
            "Linux Bluetooth adapter status will be checked when active",
        )));
        bt_diag_label.add_css_class("caption");
        bt_diag_label.add_css_class("sumo-secondary");
        bt_diag_label.set_xalign(0.0);
        bt_diag_label.set_hexpand(true);
        bt_diag_label.set_wrap(true);
        diag_row.append(&bt_diag_label);

        let diag_btn = gtk4::Button::new();
        diag_btn.add_css_class("sumo-btn-ghost");
        diag_btn.add_css_class("sumo-mini-btn");
        diag_row.append(&diag_btn);

        top_bar.append(&diag_row);

        // Collapsible discovered BLE devices drawer
        let scan_revealer = gtk4::Revealer::new();
        scan_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        scan_revealer.set_reveal_child(false);

        let scan_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        scan_card.add_css_class("sumo-card");

        let scan_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let scan_hdr_lbl = gtk4::Label::new(Some(tr(
            locale,
            "发现的蓝牙智能魔方（点击连接）",
            "Discovered BLE Smart Cubes",
        )));
        scan_hdr_lbl.add_css_class("sumo-section-title");
        scan_hdr_lbl.set_xalign(0.0);
        scan_hdr_lbl.set_hexpand(true);
        scan_hdr.append(&scan_hdr_lbl);

        let scan_dismiss_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        scan_dismiss_btn.add_css_class("flat");
        scan_dismiss_btn.add_css_class("sumo-mini-btn");
        scan_hdr.append(&scan_dismiss_btn);
        scan_card.append(&scan_hdr);

        let scan_list = gtk4::ListBox::new();
        scan_list.set_selection_mode(gtk4::SelectionMode::None);
        scan_list.add_css_class("boxed-list");
        scan_card.append(&scan_list);

        scan_revealer.set_child(Some(&scan_card));
        top_bar.append(&scan_revealer);
        root.append(&top_bar);

        // Main Responsive 2-Pane Split (Left 3D+2D Stage | Right Tabbed Controls)
        let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_wide_handle(true);
        paned.set_position(490);
        paned.set_resize_start_child(true);
        paned.set_shrink_start_child(false);
        paned.set_resize_end_child(true);
        paned.set_shrink_end_child(false);

        // Left Stage: 3D MagLev Viewport + 54-Sticker Cairo 2D Net
        let left_stage = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        left_stage.set_size_request(356, -1);
        left_stage.set_margin_top(12);
        left_stage.set_margin_bottom(16);
        left_stage.set_margin_start(16);
        left_stage.set_margin_end(8);
        left_stage.set_hexpand(true);
        left_stage.set_vexpand(true);

        let stage_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        stage_card.add_css_class("sumo-cube3d-slot");
        stage_card.set_overflow(gtk4::Overflow::Hidden);
        stage_card.set_hexpand(true);
        stage_card.set_vexpand(true);

        let stage_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        stage_hdr.set_margin_top(10);
        stage_hdr.set_margin_start(12);
        stage_hdr.set_margin_end(12);

        let stage_title_lbl = gtk4::Label::new(None);
        stage_title_lbl.add_css_class("sumo-section-title");
        stage_title_lbl.set_xalign(0.0);
        stage_title_lbl.set_hexpand(true);
        stage_hdr.append(&stage_title_lbl);

        let solve_status_pill = gtk4::Label::new(None);
        solve_status_pill.add_css_class("sumo-pill");
        stage_hdr.append(&solve_status_pill);

        let calibrate_btn = gtk4::Button::new();
        calibrate_btn.add_css_class("sumo-btn-ghost");
        calibrate_btn.add_css_class("sumo-mini-btn");
        stage_hdr.append(&calibrate_btn);

        stage_card.append(&stage_hdr);

        let cube3d = Cube3dWidget::new();
        cube3d.set_dark_mode(cfg.theme_mode.is_dark());
        cube3d.set_locale(locale);
        cube3d.set_stage_mask_auto_enabled(false);
        cube3d.set_palette(palette.clone());
        stage_card.append(&cube3d.widget());

        left_stage.append(&stage_card);

        let net_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        net_card.add_css_class("sumo-card");
        net_card.set_hexpand(true);

        let net_title_lbl = gtk4::Label::new(None);
        net_title_lbl.add_css_class("sumo-section-title");
        net_title_lbl.set_xalign(0.0);
        net_card.append(&net_title_lbl);

        let cube2d = Cube2DNet::new();
        cube2d.set_dark_mode(cfg.theme_mode.is_dark());
        cube2d.set_state(&CubeState::solved(CubeMode::Cube3x3), palette);
        net_card.append(&cube2d.widget());

        left_stage.append(&net_card);
        paned.set_start_child(Some(&left_stage));

        // Right Pane: StackSwitcher + Scrolled Stack (Live | WR Replay | Phone Gyro)
        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        right_col.set_size_request(360, -1);
        right_col.set_margin_top(12);
        right_col.set_margin_bottom(16);
        right_col.set_margin_start(8);
        right_col.set_margin_end(16);
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);

        let right_stack = gtk4::Stack::new();
        right_stack.set_hexpand(true);
        right_stack.set_vexpand(true);
        right_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);

        let stack_switcher = gtk4::StackSwitcher::new();
        stack_switcher.set_stack(Some(&right_stack));
        stack_switcher.set_halign(gtk4::Align::Start);
        right_col.append(&stack_switcher);

        // --- Tab 1: Live Training & Virtual Cube ---
        let live_tab = gtk4::Box::new(gtk4::Orientation::Vertical, 10);

        let live_summary_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        live_summary_card.add_css_class("sumo-card");

        let live_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let live_title_lbl = gtk4::Label::new(None);
        live_title_lbl.add_css_class("sumo-section-title");
        live_title_lbl.set_xalign(0.0);
        live_title_lbl.set_hexpand(true);
        live_hdr.append(&live_title_lbl);

        let live_moves_pill = gtk4::Label::new(Some("0"));
        live_moves_pill.add_css_class("sumo-pill");
        live_hdr.append(&live_moves_pill);
        live_summary_card.append(&live_hdr);

        let live_clock_lbl = gtk4::Label::new(Some("0.00"));
        live_clock_lbl.add_css_class("sumo-smart-clock");
        live_clock_lbl.set_xalign(0.0);
        live_summary_card.append(&live_clock_lbl);

        let live_scramble_lbl = gtk4::Label::new(Some("—"));
        live_scramble_lbl.add_css_class("sumo-formula-strip");
        live_scramble_lbl.set_wrap(true);
        live_scramble_lbl.set_xalign(0.0);
        live_scramble_lbl.set_selectable(true);
        live_summary_card.append(&live_scramble_lbl);

        let scramble_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let scramble_btn = gtk4::Button::new();
        scramble_btn.add_css_class("sumo-btn-primary");
        scramble_actions.append(&scramble_btn);

        let reset_btn = gtk4::Button::new();
        reset_btn.add_css_class("sumo-btn-ghost");
        scramble_actions.append(&reset_btn);
        live_summary_card.append(&scramble_actions);

        live_tab.append(&live_summary_card);

        // 12-move quick keypad
        let keypad_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        keypad_card.add_css_class("sumo-card");

        let keypad_title_lbl = gtk4::Label::new(None);
        keypad_title_lbl.add_css_class("sumo-section-title");
        keypad_title_lbl.set_xalign(0.0);
        keypad_card.append(&keypad_title_lbl);

        let keypad_grid = gtk4::Grid::new();
        keypad_grid.set_row_spacing(6);
        keypad_grid.set_column_spacing(6);
        keypad_grid.set_column_homogeneous(true);
        let mut keypad_buttons = Vec::with_capacity(QUICK_MOVES.len());
        for (idx, mv) in QUICK_MOVES.iter().enumerate() {
            let btn = gtk4::Button::with_label(mv);
            btn.add_css_class("sumo-btn-ghost");
            btn.add_css_class("sumo-keypad-btn");
            let col = (idx % 6) as i32;
            let row = (idx / 6) as i32;
            keypad_grid.attach(&btn, col, row, 1, 1);
            keypad_buttons.push((*mv, btn));
        }
        keypad_card.append(&keypad_grid);

        let move_log_lbl = gtk4::Label::new(Some("—"));
        move_log_lbl.add_css_class("sumo-formula-strip");
        move_log_lbl.set_wrap(true);
        move_log_lbl.set_xalign(0.0);
        move_log_lbl.set_selectable(true);
        keypad_card.append(&move_log_lbl);

        let live_actions = gtk4::FlowBox::new();
        live_actions.set_selection_mode(gtk4::SelectionMode::None);
        live_actions.set_min_children_per_line(2);
        live_actions.set_max_children_per_line(3);
        live_actions.set_column_spacing(8);
        live_actions.set_row_spacing(6);

        let save_solve_btn = gtk4::Button::new();
        save_solve_btn.add_css_class("sumo-btn-primary");
        save_solve_btn.set_sensitive(false);
        live_actions.insert(&save_solve_btn, -1);

        let live_ai_btn = gtk4::Button::new();
        live_ai_btn.add_css_class("sumo-btn-ghost");
        live_actions.insert(&live_ai_btn, -1);

        let live_export_btn = gtk4::Button::new();
        live_export_btn.add_css_class("sumo-btn-ghost");
        live_actions.insert(&live_export_btn, -1);

        keypad_card.append(&live_actions);
        live_tab.append(&keypad_card);

        // --- Tab 2: World Records (WR) Replay ---
        let wr_tab = gtk4::Box::new(gtk4::Orientation::Vertical, 10);

        let wr_list = gtk4::ListBox::new();
        wr_list.set_selection_mode(gtk4::SelectionMode::Single);
        wr_list.add_css_class("boxed-list");
        for wr in load_world_records() {
            let row = build_wr_list_row(wr);
            wr_list.append(&row);
        }
        wr_tab.append(&wr_list);

        let wr_detail_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        wr_detail_card.add_css_class("sumo-card");

        let wr_title_lbl = gtk4::Label::new(None);
        wr_title_lbl.add_css_class("title-4");
        wr_title_lbl.set_xalign(0.0);
        wr_title_lbl.set_wrap(true);
        wr_detail_card.append(&wr_title_lbl);

        let wr_meta_lbl = gtk4::Label::new(None);
        wr_meta_lbl.add_css_class("sumo-pill");
        wr_meta_lbl.add_css_class("sumo-pill-accent");
        wr_meta_lbl.set_halign(gtk4::Align::Start);
        wr_detail_card.append(&wr_meta_lbl);

        let wr_summary_lbl = gtk4::Label::new(None);
        wr_summary_lbl.add_css_class("sumo-secondary");
        wr_summary_lbl.set_xalign(0.0);
        wr_summary_lbl.set_wrap(true);
        wr_detail_card.append(&wr_summary_lbl);

        let wr_scramble_lbl = gtk4::Label::new(None);
        wr_scramble_lbl.add_css_class("sumo-formula-strip");
        wr_scramble_lbl.set_wrap(true);
        wr_scramble_lbl.set_xalign(0.0);
        wr_scramble_lbl.set_selectable(true);
        wr_detail_card.append(&wr_scramble_lbl);

        let wr_solution_lbl = gtk4::Label::new(None);
        wr_solution_lbl.add_css_class("sumo-formula-strip");
        wr_solution_lbl.set_wrap(true);
        wr_solution_lbl.set_xalign(0.0);
        wr_solution_lbl.set_selectable(true);
        wr_detail_card.append(&wr_solution_lbl);

        let wr_actions = gtk4::FlowBox::new();
        wr_actions.set_selection_mode(gtk4::SelectionMode::None);
        wr_actions.set_min_children_per_line(2);
        wr_actions.set_max_children_per_line(3);
        wr_actions.set_column_spacing(8);
        wr_actions.set_row_spacing(6);

        let wr_play_btn = gtk4::Button::new();
        wr_play_btn.add_css_class("sumo-btn-primary");
        wr_actions.insert(&wr_play_btn, -1);

        let wr_ai_btn = gtk4::Button::new();
        wr_ai_btn.add_css_class("sumo-btn-ghost");
        wr_actions.insert(&wr_ai_btn, -1);

        let wr_export_btn = gtk4::Button::new();
        wr_export_btn.add_css_class("sumo-btn-ghost");
        wr_actions.insert(&wr_export_btn, -1);

        wr_detail_card.append(&wr_actions);
        wr_tab.append(&wr_detail_card);

        // --- Tab 3: Phone Gyro LAN Bridge ---
        let phone_tab = gtk4::Box::new(gtk4::Orientation::Vertical, 10);

        let phone_ctrl_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        phone_ctrl_card.add_css_class("sumo-card");

        let phone_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let phone_toggle_btn = gtk4::Button::new();
        phone_toggle_btn.add_css_class("sumo-btn-primary");
        phone_hdr.append(&phone_toggle_btn);

        let phone_cal_btn = gtk4::Button::new();
        phone_cal_btn.add_css_class("sumo-btn-ghost");
        phone_hdr.append(&phone_cal_btn);

        let phone_hdr_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        phone_hdr_spacer.set_hexpand(true);
        phone_hdr.append(&phone_hdr_spacer);

        let phone_status_pill = gtk4::Label::new(None);
        phone_status_pill.add_css_class("sumo-pill");
        phone_hdr.append(&phone_status_pill);
        phone_ctrl_card.append(&phone_hdr);

        let phone_hint_lbl = gtk4::Label::new(None);
        phone_hint_lbl.add_css_class("sumo-secondary");
        phone_hint_lbl.add_css_class("caption");
        phone_hint_lbl.set_xalign(0.0);
        phone_hint_lbl.set_wrap(true);
        phone_ctrl_card.append(&phone_hint_lbl);

        // QR Code & URL block (visible while server is running)
        let phone_qr_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        phone_qr_box.set_visible(false);

        let phone_qr_picture = gtk4::Picture::new();
        phone_qr_picture.add_css_class("sumo-smart-qr");
        phone_qr_picture.set_size_request(152, 152);
        phone_qr_picture.set_can_shrink(true);
        phone_qr_picture.set_content_fit(gtk4::ContentFit::Contain);
        phone_qr_box.append(&phone_qr_picture);

        let phone_links_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        phone_links_col.set_hexpand(true);

        let phone_url_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let phone_url_lbl = gtk4::Label::new(None);
        phone_url_lbl.add_css_class("sumo-formula-strip");
        phone_url_lbl.set_hexpand(true);
        phone_url_lbl.set_xalign(0.0);
        phone_url_lbl.set_wrap(true);
        phone_url_lbl.set_selectable(true);
        phone_url_row.append(&phone_url_lbl);

        let phone_copy_url_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        phone_copy_url_btn.add_css_class("sumo-btn-ghost");
        phone_copy_url_btn.add_css_class("sumo-mini-btn");
        phone_url_row.append(&phone_copy_url_btn);
        phone_links_col.append(&phone_url_row);

        let phone_adb_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let phone_adb_lbl = gtk4::Label::new(None);
        phone_adb_lbl.add_css_class("sumo-formula-strip");
        phone_adb_lbl.set_hexpand(true);
        phone_adb_lbl.set_xalign(0.0);
        phone_adb_lbl.set_wrap(true);
        phone_adb_lbl.set_selectable(true);
        phone_adb_row.append(&phone_adb_lbl);

        let phone_copy_adb_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        phone_copy_adb_btn.add_css_class("sumo-btn-ghost");
        phone_copy_adb_btn.add_css_class("sumo-mini-btn");
        phone_adb_row.append(&phone_copy_adb_btn);
        phone_links_col.append(&phone_adb_row);

        phone_qr_box.append(&phone_links_col);
        phone_ctrl_card.append(&phone_qr_box);
        phone_tab.append(&phone_ctrl_card);

        // Gyro & Latency Telemetry Grid
        let telemetry_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        telemetry_card.add_css_class("sumo-card");

        let telemetry_flow = gtk4::FlowBox::new();
        telemetry_flow.set_selection_mode(gtk4::SelectionMode::None);
        telemetry_flow.set_homogeneous(true);
        telemetry_flow.set_min_children_per_line(2);
        telemetry_flow.set_max_children_per_line(3);
        telemetry_flow.set_column_spacing(8);
        telemetry_flow.set_row_spacing(8);

        let (t_yaw, telemetry_yaw_val) = build_telemetry_tile("Yaw", "0.0°");
        let (t_pitch, telemetry_pitch_val) = build_telemetry_tile("Pitch", "0.0°");
        let (t_roll, telemetry_roll_val) = build_telemetry_tile("Roll", "0.0°");
        let (t_rtt, telemetry_rtt_val) = build_telemetry_tile("RTT", "-- ms");
        let (t_jitter, telemetry_jitter_val) = build_telemetry_tile("Jitter", "-- ms");
        let (t_hz, telemetry_hz_val) = build_telemetry_tile("Rate", "0 Hz");

        telemetry_flow.append(&t_yaw);
        telemetry_flow.append(&t_pitch);
        telemetry_flow.append(&t_roll);
        telemetry_flow.append(&t_rtt);
        telemetry_flow.append(&t_jitter);
        telemetry_flow.append(&t_hz);
        telemetry_card.append(&telemetry_flow);
        phone_tab.append(&telemetry_card);

        right_stack.add_titled(&live_tab, Some("live"), tr(locale, "实时训练", "Live"));
        right_stack.add_titled(
            &wr_tab,
            Some("records"),
            tr(locale, "世界纪录", "World Records"),
        );
        right_stack.add_titled(
            &phone_tab,
            Some("phone"),
            tr(locale, "手机陀螺仪", "Phone Gyro"),
        );

        let right_scroll = gtk4::ScrolledWindow::new();
        right_scroll.set_hexpand(true);
        right_scroll.set_vexpand(true);
        right_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        right_scroll.set_child(Some(&right_stack));
        right_col.append(&right_scroll);

        paned.set_end_child(Some(&right_col));
        root.append(&paned);

        let inner = Rc::new(SmartCubeInner {
            state: state.clone(),
            window_weak: window.downgrade(),
            toast_weak: toast_overlay.downgrade(),
            locale: Cell::new(locale),
            active: Cell::new(false),
            probed_bt_once: Cell::new(false),
            session: RefCell::new(SmartCubeSessionController::new()),
            cube3d: cube3d.clone(),
            cube2d: cube2d.clone(),
            ble_handle: RefCell::new(None),
            ble_gen: Cell::new(0),
            scanning_ble: Cell::new(false),
            latest_bt_status: RefCell::new(None),
            scanned_devices: RefCell::new(Vec::new()),
            gyro_coord: PhoneGyroCoordinator::new(PhoneGyroServer::new()),
            gyro_rx: RefCell::new(None),
            gyro_starting: Cell::new(false),
            gyro_running: Cell::new(false),
            gyro_info: RefCell::new(PhoneGyroBridgeInfo::default()),
            gyro_rtts: RefCell::new(VecDeque::with_capacity(MAX_GYRO_HISTORY)),
            gyro_timestamps: RefCell::new(VecDeque::with_capacity(MAX_GYRO_HISTORY)),
            last_raw_quat: Cell::new(None),
            calib_ref_quat: Cell::new(None),
            selected_wr_idx: Cell::new(0),
            on_open_video_export: RefCell::new(None),
            on_open_ai_report: RefCell::new(None),
            bt_diag_label,
            bt_diag_icon,
            diag_btn,
            scan_btn,
            mac_entry,
            virtual_btn,
            disconnect_btn,
            conn_pill,
            battery_pill,
            scan_revealer,
            scan_hdr_lbl,
            scan_list,
            scan_dismiss_btn,
            stage_title_lbl,
            solve_status_pill,
            calibrate_btn,
            net_title_lbl,
            right_stack: right_stack.clone(),
            live_title_lbl,
            live_clock_lbl,
            live_moves_pill,
            live_scramble_lbl,
            scramble_btn,
            reset_btn,
            keypad_title_lbl,
            move_log_lbl,
            save_solve_btn,
            live_ai_btn,
            live_export_btn,
            wr_list: wr_list.clone(),
            wr_title_lbl,
            wr_meta_lbl,
            wr_summary_lbl,
            wr_scramble_lbl,
            wr_solution_lbl,
            wr_play_btn,
            wr_ai_btn,
            wr_export_btn,
            phone_toggle_btn,
            phone_status_pill,
            phone_hint_lbl,
            phone_qr_box,
            phone_qr_picture,
            phone_url_lbl,
            phone_copy_url_btn,
            phone_adb_lbl,
            phone_copy_adb_btn,
            phone_cal_btn,
            telemetry_yaw_val,
            telemetry_pitch_val,
            telemetry_roll_val,
            telemetry_rtt_val,
            telemetry_jitter_val,
            telemetry_hz_val,
        });

        // Keep 2D net and solved status pill synced when WR replay animates or seeks on the 3D stage.
        {
            let inner_weak = Rc::downgrade(&inner);
            cube3d.set_on_state_changed(Rc::new(move |cube_state| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.session.borrow().active_wr().is_some() {
                    let pal = inner_ref.state.palette();
                    inner_ref.cube2d.set_state(cube_state, pal);
                    sync_solve_status_pill(&inner_ref, cube_state.is_solved());
                }
            }));
        }

        wire_top_bar_actions(&inner);
        wire_live_tab_actions(&inner, &keypad_buttons);
        wire_wr_tab_actions(&inner);
        wire_phone_tab_actions(&inner);

        if let Some(first_row) = inner.wr_list.row_at_index(0) {
            inner.wr_list.select_row(Some(&first_row));
        }
        refresh_wr_detail(&inner);
        apply_localized_labels(&inner);
        sync_live_ui(&inner);
        sync_phone_ui(&inner);

        let sub_id = {
            let inner_weak = Rc::downgrade(&inner);
            state.subscribe(move |event| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                match event {
                    StateEvent::ThemeChanged => {
                        let is_dark = inner_ref.state.config().theme_mode.is_dark();
                        inner_ref.cube3d.set_dark_mode(is_dark);
                        inner_ref.cube2d.set_dark_mode(is_dark);
                    }
                    StateEvent::ConfigChanged => {
                        let cfg = inner_ref.state.config();
                        let pal = inner_ref.state.palette();
                        inner_ref.locale.set(cfg.locale);
                        inner_ref.cube3d.set_locale(cfg.locale);
                        inner_ref.cube3d.set_palette(pal.clone());
                        let st = inner_ref.session.borrow().cube_state().clone();
                        inner_ref.cube2d.set_state(&st, pal);
                        apply_localized_labels(&inner_ref);
                        refresh_wr_detail(&inner_ref);
                        sync_live_ui(&inner_ref);
                        sync_phone_ui(&inner_ref);
                    }
                    _ => {}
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
                    shutdown_inner(&inner_ref, true);
                }
            });
        }

        Self { root, inner }
    }

    /// Returns the root GTK widget for mounting inside `MainWindow`'s `ViewStack`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Returns the dedicated 3D MagLev viewport widget (for Task 6 offscreen video export).
    pub fn cube3d(&self) -> &Cube3dWidget {
        &self.inner.cube3d
    }

    /// Registers a callback invoked when the user triggers offline video export (Task 6 hook).
    pub fn set_on_open_video_export(&self, cb: Rc<dyn Fn(SmartCubeVideoRequest)>) {
        *self.inner.on_open_video_export.borrow_mut() = Some(cb);
    }

    /// Registers a callback invoked when the user triggers AI solve coaching (Task 7 hook).
    pub fn set_on_open_ai_report(&self, cb: Rc<dyn Fn(SolveAnalysisInput)>) {
        *self.inner.on_open_ai_report.borrow_mut() = Some(cb);
    }

    /// Activates or deactivates the view on `adw::ViewStack` switches, cleanly stopping background
    /// BLE/phone-gyro/3D tasks when leaving the page so idle CPU stays at 0%.
    pub fn set_active(&self, active: bool) {
        self.inner.active.set(active);
        if active {
            if !self.inner.probed_bt_once.replace(true) {
                probe_bluetooth_diagnostics(&self.inner);
            }
        } else {
            shutdown_inner(&self.inner, false);
        }
    }

    /// Synchronously drains background phone gyro server, disconnects BLE, and halts 3D playback on window close.
    pub fn shutdown(&self) {
        self.inner.active.set(false);
        shutdown_inner(&self.inner, true);
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn shutdown_inner(inner: &Rc<SmartCubeInner>, block_until_stopped: bool) {
    inner.cube3d.pause();
    disconnect_ble_session(inner);
    stop_phone_gyro_server(inner, block_until_stopped);
}

fn disconnect_ble_session(inner: &Rc<SmartCubeInner>) {
    inner.ble_gen.set(inner.ble_gen.get().wrapping_add(1));
    if let Some(handle) = inner.ble_handle.borrow_mut().take() {
        handle.disconnect();
    }
    inner.disconnect_btn.set_sensitive(false);
    inner.battery_pill.set_visible(false);
    sync_connection_pill(inner, None);
}

fn stop_phone_gyro_server(inner: &Rc<SmartCubeInner>, block_until_stopped: bool) {
    let my_gen = inner.gyro_coord.next_gen();
    if let Some(rx) = inner.gyro_rx.borrow_mut().take() {
        rx.close();
    }
    let was_starting = inner.gyro_starting.replace(false);
    let was_running = inner.gyro_running.replace(false);
    inner.phone_toggle_btn.set_sensitive(true);
    *inner.gyro_info.borrow_mut() = PhoneGyroBridgeInfo::default();
    reset_telemetry_labels(inner);
    sync_phone_ui(inner);

    if !was_running && !was_starting {
        return;
    }

    let coord = inner.gyro_coord.clone();
    if block_until_stopped {
        shared_runtime().block_on(async move {
            let _ = tokio::time::timeout(SHUTDOWN_WAIT_TIMEOUT, coord.stop_for_gen(my_gen)).await;
        });
    } else {
        shared_runtime().spawn(async move {
            let _ = coord.stop_for_gen(my_gen).await;
        });
    }
}

fn reset_telemetry_labels(inner: &Rc<SmartCubeInner>) {
    inner.telemetry_yaw_val.set_text("0.0°");
    inner.telemetry_pitch_val.set_text("0.0°");
    inner.telemetry_roll_val.set_text("0.0°");
    inner.telemetry_rtt_val.set_text("-- ms");
    inner.telemetry_jitter_val.set_text("-- ms");
    inner.telemetry_hz_val.set_text("0 Hz");
}

fn build_telemetry_tile(title_text: &str, initial_val: &str) -> (gtk4::Box, gtk4::Label) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    card.add_css_class("sumo-timer-stat-card");

    let title = gtk4::Label::new(Some(title_text));
    title.add_css_class("sumo-muted");
    title.add_css_class("caption");
    title.set_xalign(0.0);

    let val = gtk4::Label::new(Some(initial_val));
    val.add_css_class("sumo-timer-stat-value");
    val.set_xalign(0.0);

    card.append(&title);
    card.append(&val);
    (card, val)
}

fn build_wr_list_row(wr: &WorldRecordPreset) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    let bx = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bx.set_margin_top(6);
    bx.set_margin_bottom(6);
    bx.set_margin_start(10);
    bx.set_margin_end(10);

    let title = gtk4::Label::new(Some(&wr.title));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let sub = gtk4::Label::new(Some(&format!(
        "{} · {} · {:.2} TPS",
        wr.competition, wr.date, wr.tps
    )));
    sub.add_css_class("caption");
    sub.add_css_class("sumo-muted");
    sub.set_xalign(0.0);
    sub.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    bx.append(&title);
    bx.append(&sub);
    row.set_child(Some(&bx));
    row
}

fn wire_top_bar_actions(inner: &Rc<SmartCubeInner>) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.diag_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                probe_bluetooth_diagnostics(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.scan_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                start_ble_scan(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.scan_dismiss_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                inner_ref.scan_revealer.set_reveal_child(false);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.virtual_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                connect_virtual_session(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.disconnect_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                let locale = inner_ref.locale.get();
                disconnect_ble_session(&inner_ref);
                show_toast(
                    &inner_ref.toast_weak,
                    tr(locale, "已断开智能魔方连接", "Smart cube disconnected"),
                );
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.calibrate_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                calibrate_gyro_orientation(&inner_ref);
            }
        });
    }
}

fn wire_live_tab_actions(
    inner: &Rc<SmartCubeInner>,
    keypad_buttons: &[(&'static str, gtk4::Button)],
) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.scramble_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let mut rng = rand::rng();
            let scramble = generate_scramble(CubeMode::Cube3x3, &mut rng);
            let res = inner_ref.session.borrow_mut().apply_scramble(&scramble);
            if let Err(err) = res {
                show_toast(&inner_ref.toast_weak, &err.to_string());
                return;
            }
            let st = inner_ref.session.borrow().cube_state().clone();
            let pal = inner_ref.state.palette();
            inner_ref.cube3d.set_live_cube_state(&st);
            inner_ref.cube2d.set_state(&st, pal);
            sync_live_ui(&inner_ref);
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.reset_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref.session.borrow_mut().reset();
            let st = inner_ref.session.borrow().cube_state().clone();
            let pal = inner_ref.state.palette();
            inner_ref.cube3d.set_live_cube_state(&st);
            inner_ref.cube2d.set_state(&st, pal);
            sync_live_ui(&inner_ref);
        });
    }

    for &(mv, ref btn) in keypad_buttons {
        let inner_weak = Rc::downgrade(inner);
        btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            trigger_keypad_move(&inner_ref, mv);
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.save_solve_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                save_completed_solve_to_history(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.live_ai_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                trigger_ai_report_hook(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.live_export_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                trigger_video_export_hook(&inner_ref);
            }
        });
    }
}

fn wire_wr_tab_actions(inner: &Rc<SmartCubeInner>) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.wr_list.connect_row_selected(move |_, row| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if let Some(r) = row {
                let idx = usize::try_from(r.index()).unwrap_or(0);
                inner_ref.selected_wr_idx.set(idx);
                refresh_wr_detail(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.wr_play_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            load_selected_wr_and_play(&inner_ref);
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.wr_ai_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            ensure_selected_wr_loaded(&inner_ref);
            trigger_ai_report_hook(&inner_ref);
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.wr_export_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            ensure_selected_wr_loaded(&inner_ref);
            trigger_video_export_hook(&inner_ref);
        });
    }
}

/// Returns the primary phone bridge URL shown in the QR code and copied by the Copy URL button.
pub fn primary_bridge_url(urls: &[String]) -> Option<&str> {
    urls.iter()
        .map(String::as_str)
        .map(str::trim)
        .find(|u| !u.is_empty())
}

fn wire_phone_tab_actions(inner: &Rc<SmartCubeInner>) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.phone_toggle_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.gyro_running.get() {
                stop_phone_gyro_server(&inner_ref, false);
            } else {
                start_phone_gyro_server(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.phone_cal_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                calibrate_gyro_orientation(&inner_ref);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.phone_copy_url_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let primary_url = {
                let info = inner_ref.gyro_info.borrow();
                primary_bridge_url(&info.urls).map(str::to_string)
            };
            if let Some(url) = primary_url {
                copy_to_clipboard(
                    &inner_ref,
                    &url,
                    tr(inner_ref.locale.get(), "已复制访问链接", "URL copied"),
                );
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.phone_copy_adb_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let cmd = inner_ref.phone_adb_lbl.text().to_string();
            if !cmd.trim().is_empty() {
                copy_to_clipboard(
                    &inner_ref,
                    &cmd,
                    tr(
                        inner_ref.locale.get(),
                        "已复制 adb 端口转发命令",
                        "adb command copied",
                    ),
                );
            }
        });
    }
}

fn copy_to_clipboard(inner: &Rc<SmartCubeInner>, text: &str, toast_msg: &str) {
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(text);
        show_toast(&inner.toast_weak, toast_msg);
    }
}

fn calibrate_gyro_orientation(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    if let Some(raw) = inner.last_raw_quat.get() {
        inner.calib_ref_quat.set(Some(raw));
    } else {
        inner.calib_ref_quat.set(None);
    }
    inner
        .cube3d
        .set_external_camera_quat(MaglevSceneState::default_camera_quat());
    show_toast(
        &inner.toast_weak,
        tr(locale, "已校准魔方默认朝向", "Cube orientation calibrated"),
    );
}

fn apply_calibrated_gyro_quat(inner: &Rc<SmartCubeInner>, raw_quat: Quat) {
    if !raw_quat.is_finite() {
        return;
    }
    inner.last_raw_quat.set(Some(raw_quat));
    let ref_q = match inner.calib_ref_quat.get() {
        Some(q) => q,
        None => {
            inner.calib_ref_quat.set(Some(raw_quat));
            raw_quat
        }
    };
    let delta = raw_quat.multiply(ref_q.conjugate()).normalize();
    let target = delta
        .multiply(MaglevSceneState::default_camera_quat())
        .normalize();
    inner.cube3d.set_external_camera_quat(target);
}

fn probe_bluetooth_diagnostics(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    inner.bt_diag_label.set_text(tr(
        locale,
        "正在检测 Linux 蓝牙硬件与 BlueZ 服务...",
        "Checking Linux Bluetooth & BlueZ...",
    ));

    let (tx, rx) = async_channel::bounded::<BluetoothAdapterStatus>(1);
    shared_runtime().spawn(async move {
        let status = check_linux_bluetooth_status().await;
        let _ = tx.send(status).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(status) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        apply_bt_diagnostics(&inner_ref, status);
    });
}

fn apply_bt_diagnostics(inner: &Rc<SmartCubeInner>, status: BluetoothAdapterStatus) {
    let icon = if status.available {
        "bluetooth-active-symbolic"
    } else {
        "bluetooth-disabled-symbolic"
    };
    inner.bt_diag_icon.set_icon_name(Some(icon));
    inner.bt_diag_label.remove_css_class("sumo-validation-ok");
    inner.bt_diag_label.remove_css_class("sumo-validation-err");
    if status.available {
        inner.bt_diag_label.add_css_class("sumo-validation-ok");
    } else {
        inner.bt_diag_label.add_css_class("sumo-validation-err");
    }
    let summary = match &status.adapter_name {
        Some(name) => format!("{} ({name})", status.message),
        None => status.message.clone(),
    };
    inner.bt_diag_label.set_text(&summary);
    *inner.latest_bt_status.borrow_mut() = Some(status);
}

fn start_ble_scan(inner: &Rc<SmartCubeInner>) {
    if inner.scanning_ble.get() {
        return;
    }
    let locale = inner.locale.get();
    inner.scanning_ble.set(true);
    inner.scan_btn.set_sensitive(false);
    inner
        .scan_btn
        .set_label(sumo_core::t("smart.scanning", locale));

    let (tx, rx) = async_channel::bounded(1);
    shared_runtime().spawn(async move {
        let status = check_linux_bluetooth_status().await;
        let scan_res = if status.available {
            scan_ble_cubes(4000).await
        } else {
            Err(sumo_services::ble::BleError::BluetoothUnavailable(
                status.message.clone(),
            ))
        };
        let _ = tx.send((status, scan_res)).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok((status, scan_res)) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        inner_ref.scanning_ble.set(false);
        inner_ref.scan_btn.set_sensitive(true);
        let loc = inner_ref.locale.get();
        inner_ref
            .scan_btn
            .set_label(sumo_core::t("smart.connectBle", loc));
        apply_bt_diagnostics(&inner_ref, status);

        match scan_res {
            Ok(devices) => {
                populate_scanned_devices(&inner_ref, devices);
            }
            Err(err) => {
                show_toast(&inner_ref.toast_weak, &err.to_string());
            }
        }
    });
}

fn populate_scanned_devices(inner: &Rc<SmartCubeInner>, devices: Vec<ScannedCubeDevice>) {
    while let Some(child) = inner.scan_list.first_child() {
        inner.scan_list.remove(&child);
    }
    let locale = inner.locale.get();
    if devices.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未扫描到已唤醒的 GAN / 魔域 / 奇艺蓝牙魔方。请转动魔方唤醒指示灯后重试，或直接使用虚拟智能魔方。",
            "No awake GAN / MoYu / QiYi BLE cubes found. Turn the cube to wake it and retry, or use Virtual Cube.",
        )));
        empty.add_css_class("sumo-muted");
        empty.add_css_class("caption");
        empty.set_wrap(true);
        empty.set_margin_top(8);
        empty.set_margin_bottom(8);
        empty.set_margin_start(10);
        empty.set_margin_end(10);
        inner.scan_list.append(&empty);
    } else {
        for dev in &devices {
            let row = gtk4::ListBoxRow::new();
            let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            hbox.set_margin_top(6);
            hbox.set_margin_bottom(6);
            hbox.set_margin_start(10);
            hbox.set_margin_end(10);

            let info = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            info.set_hexpand(true);
            let title = gtk4::Label::new(Some(&dev.name));
            title.add_css_class("heading");
            title.set_xalign(0.0);

            let rssi_text = dev
                .rssi
                .map(|r| format!("{r} dBm"))
                .unwrap_or_else(|| "-- dBm".to_string());
            let sub = gtk4::Label::new(Some(&format!(
                "{} · {} · {}",
                dev.brand.short_label(),
                dev.address,
                rssi_text
            )));
            sub.add_css_class("caption");
            sub.add_css_class("sumo-muted");
            sub.set_xalign(0.0);

            info.append(&title);
            info.append(&sub);
            hbox.append(&info);

            let connect_btn = gtk4::Button::with_label(tr(locale, "连接", "Connect"));
            connect_btn.add_css_class("sumo-btn-primary");
            connect_btn.add_css_class("sumo-mini-btn");
            connect_btn.set_valign(gtk4::Align::Center);
            {
                let inner_weak = Rc::downgrade(inner);
                let device = dev.clone();
                connect_btn.connect_clicked(move |_| {
                    if let Some(inner_ref) = inner_weak.upgrade() {
                        connect_discovered_ble_device(&inner_ref, &device);
                    }
                });
            }
            hbox.append(&connect_btn);
            row.set_child(Some(&hbox));
            inner.scan_list.append(&row);
        }
    }
    *inner.scanned_devices.borrow_mut() = devices;
    inner.scan_revealer.set_reveal_child(true);
}

fn connect_discovered_ble_device(inner: &Rc<SmartCubeInner>, device: &ScannedCubeDevice) {
    let locale = inner.locale.get();
    let mac_text = inner.mac_entry.text().to_string();
    let mac_override = if mac_text.trim().is_empty() {
        None
    } else {
        match parse_mac_address(&mac_text) {
            Some(bytes) => Some(bytes),
            None => {
                show_toast(
                    &inner.toast_weak,
                    tr(
                        locale,
                        "MAC 地址格式无效（示例：AA:BB:CC:DD:EE:FF）",
                        "Invalid MAC address format (e.g. AA:BB:CC:DD:EE:FF)",
                    ),
                );
                return;
            }
        }
    };

    disconnect_ble_session(inner);
    let gen = inner.ble_gen.get();
    inner.scan_revealer.set_reveal_child(false);
    inner
        .conn_pill
        .set_text(sumo_core::t("smart.connecting", locale));

    let (evt_tx, evt_rx) = async_channel::unbounded::<SmartCubeEvent>();
    spawn_smart_cube_event_loop(inner, evt_rx, gen);

    let (res_tx, res_rx) = async_channel::bounded(1);
    let addr = device.address.clone();
    let brand = device.brand;
    shared_runtime().spawn(async move {
        let res = connect_ble_device(&addr, brand, mac_override, evt_tx).await;
        let _ = res_tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = res_rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        match res {
            Ok(handle) => {
                if inner_ref.ble_gen.get() != gen {
                    handle.disconnect();
                    return;
                }
                *inner_ref.ble_handle.borrow_mut() = Some(handle);
                inner_ref.disconnect_btn.set_sensitive(true);
            }
            Err(err) => {
                if inner_ref.ble_gen.get() == gen {
                    sync_connection_pill(&inner_ref, None);
                    show_toast(&inner_ref.toast_weak, &err.to_string());
                }
            }
        }
    });
}

fn connect_virtual_session(inner: &Rc<SmartCubeInner>) {
    disconnect_ble_session(inner);
    let gen = inner.ble_gen.get();
    let (evt_tx, evt_rx) = async_channel::unbounded::<SmartCubeEvent>();
    spawn_smart_cube_event_loop(inner, evt_rx, gen);
    let handle = connect_virtual_cube(evt_tx);
    *inner.ble_handle.borrow_mut() = Some(handle);
    inner.disconnect_btn.set_sensitive(true);
}

fn spawn_smart_cube_event_loop(
    inner: &Rc<SmartCubeInner>,
    rx: async_channel::Receiver<SmartCubeEvent>,
    gen: u64,
) {
    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        while let Ok(evt) = rx.recv().await {
            let Some(inner_ref) = inner_weak.upgrade() else {
                break;
            };
            if inner_ref.ble_gen.get() != gen {
                break;
            }
            handle_smart_cube_event(&inner_ref, evt);
        }
    });
}

fn handle_smart_cube_event(inner: &Rc<SmartCubeInner>, event: SmartCubeEvent) {
    let locale = inner.locale.get();
    match event {
        SmartCubeEvent::Connected {
            device_name,
            brand,
            mac: _,
        } => {
            sync_connection_pill(
                inner,
                Some(&format!("{} · {device_name}", brand.short_label())),
            );
            inner.disconnect_btn.set_sensitive(true);
        }
        SmartCubeEvent::Disconnected { reason: _ } => {
            inner.ble_handle.borrow_mut().take();
            inner.disconnect_btn.set_sensitive(false);
            inner.battery_pill.set_visible(false);
            sync_connection_pill(inner, None);
        }
        SmartCubeEvent::Battery { level } => {
            inner.battery_pill.set_text(&format!("🔋 {level}%"));
            inner.battery_pill.set_visible(true);
        }
        SmartCubeEvent::Gyro {
            quaternion,
            posture,
        } => {
            apply_calibrated_gyro_quat(inner, quaternion);
            update_posture_labels(inner, posture);
        }
        SmartCubeEvent::Move {
            notation,
            timestamp_ms,
        } => {
            apply_live_move_event(inner, &notation, timestamp_ms);
        }
        SmartCubeEvent::StatusMessage(msg) | SmartCubeEvent::Error(msg) => {
            if !msg.trim().is_empty() {
                show_toast(&inner.toast_weak, &msg);
            }
        }
    }
    let _ = locale;
}

fn trigger_keypad_move(inner: &Rc<SmartCubeInner>, mv: &str) {
    let is_virtual = inner
        .ble_handle
        .borrow()
        .as_ref()
        .is_some_and(|h| h.brand() == SmartCubeBrandId::Virtual && h.is_connected());
    if is_virtual {
        if let Some(handle) = inner.ble_handle.borrow().as_ref() {
            handle.send_virtual_move(mv);
        }
        return;
    }

    if inner.ble_handle.borrow().is_none() {
        connect_virtual_session(inner);
        if let Some(handle) = inner.ble_handle.borrow().as_ref() {
            handle.send_virtual_move(mv);
        }
        return;
    }

    apply_live_move_event(inner, mv, now_unix_ms());
}

fn apply_live_move_event(inner: &Rc<SmartCubeInner>, notation: &str, timestamp_ms: u64) {
    let was_wr = inner.session.borrow().active_wr().is_some();
    if was_wr {
        let is_valid_single =
            validate_formula(notation.trim(), CubeMode::Cube3x3).is_ok_and(|validated| {
                match validated.tokens.as_slice() {
                    [single] => CubeState::solved(CubeMode::Cube3x3)
                        .apply_move(single)
                        .is_ok(),
                    _ => false,
                }
            });
        if !is_valid_single {
            return;
        }
        inner.session.borrow_mut().reset();
        inner
            .cube3d
            .set_live_cube_state(&CubeState::solved(CubeMode::Cube3x3));
    }

    let sound_enabled = inner.state.config().sound_enabled;
    let outcome = inner
        .session
        .borrow_mut()
        .record_move(notation, timestamp_ms);

    match outcome {
        MoveRecordOutcome::Ignored => return,
        MoveRecordOutcome::Applied => {
            play_sound_cue(SoundCue::CubeMoveTick, sound_enabled);
        }
        MoveRecordOutcome::Solved(completed) => {
            play_sound_cue(SoundCue::RecordFanfare, sound_enabled);
            let locale = inner.locale.get();
            let formatted = format_timer_ms(Some(completed.duration_ms), SolvePenalty::Ok);
            let msg = if locale == AppLocale::EnUs {
                format!("Smart Cube Solved! {formatted}")
            } else {
                format!("智能魔方复原完成！用时 {formatted}")
            };
            show_toast(&inner.toast_weak, &msg);
        }
    }

    let (st, pal) = (
        inner.session.borrow().cube_state().clone(),
        inner.state.palette(),
    );
    inner.cube3d.apply_live_move(notation);
    inner.cube2d.set_state(&st, pal);
    sync_live_ui(inner);
}

fn save_completed_solve_to_history(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let completed = {
        let guard = inner.session.borrow();
        if guard.is_saved() {
            return;
        }
        guard.last_completed().cloned()
    };
    let Some(done) = completed else {
        return;
    };

    let solve = done.to_solve_record();
    let (prev_solves, add_res) = {
        let mut guard = inner.state.borrow_mut();
        let prev = guard
            .storage
            .list_timer_solves(CubeMode::Cube3x3)
            .unwrap_or_default();
        let res = guard.storage.add_timer_solve(&solve);
        (prev, res)
    };

    match add_res {
        Ok(_) => {
            inner.session.borrow_mut().mark_saved();
            inner.state.notify(StateEvent::TimerMutated);
            let formatted = format_timer_ms(Some(solve.time_ms), SolvePenalty::Ok);
            let msg = if is_new_personal_best(&prev_solves, &solve) {
                play_sound_cue(SoundCue::RecordFanfare, inner.state.config().sound_enabled);
                if locale == AppLocale::EnUs {
                    format!("Saved New 3×3 Personal Best! {formatted}")
                } else {
                    format!("已存入计时历史（刷新 3×3 个人最佳 PB：{formatted}）")
                }
            } else if locale == AppLocale::EnUs {
                format!("Smart solve {formatted} saved to timer history")
            } else {
                format!("已将智能魔方成绩 {formatted} 存入计时历史")
            };
            show_toast(&inner.toast_weak, &msg);
        }
        Err(err) => {
            show_toast(&inner.toast_weak, &err.to_string());
        }
    }
    sync_live_ui(inner);
}

fn selected_wr(inner: &Rc<SmartCubeInner>) -> Option<&'static WorldRecordPreset> {
    let all = load_world_records();
    all.get(inner.selected_wr_idx.get()).or_else(|| all.first())
}

fn ensure_selected_wr_loaded(inner: &Rc<SmartCubeInner>) {
    let Some(wr) = selected_wr(inner) else {
        return;
    };
    let already_loaded = inner
        .session
        .borrow()
        .active_wr()
        .is_some_and(|w| w.id == wr.id);
    if !already_loaded {
        let init_state = inner.session.borrow_mut().load_world_record(wr);
        let pal = inner.state.palette();
        inner.cube2d.set_state(&init_state, pal.clone());
        inner.cube3d.load_replay(&init_state, &wr.solution, pal);
        sync_live_ui(inner);
    }
}

fn load_selected_wr_and_play(inner: &Rc<SmartCubeInner>) {
    let Some(wr) = selected_wr(inner) else {
        return;
    };
    let init_state = inner.session.borrow_mut().load_world_record(wr);
    let pal = inner.state.palette();
    inner.cube2d.set_state(&init_state, pal.clone());
    inner.cube3d.load_replay(&init_state, &wr.solution, pal);
    inner.cube3d.play();
    sync_live_ui(inner);
}

fn refresh_wr_detail(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let Some(wr) = selected_wr(inner) else {
        return;
    };
    inner.wr_title_lbl.set_text(&wr.title);
    let time_fmt = format_timer_ms(Some(wr.time_ms), SolvePenalty::Ok);
    inner.wr_meta_lbl.set_text(&format!(
        "{} · {} · {time_fmt} · {:.2} TPS",
        wr.competition, wr.date, wr.tps
    ));
    inner.wr_summary_lbl.set_text(&wr.summary);
    inner.wr_scramble_lbl.set_text(&format!(
        "{}: {}  |  {}: {}",
        tr(locale, "打乱", "Scramble"),
        wr.scramble,
        tr(locale, "观察", "Insp"),
        wr.inspection
    ));
    inner.wr_solution_lbl.set_text(&format!(
        "{}: {}",
        tr(locale, "解法", "Solution"),
        wr.solution
    ));
}

fn start_phone_gyro_server(inner: &Rc<SmartCubeInner>) {
    if inner.gyro_running.get() || inner.gyro_starting.get() {
        return;
    }
    let locale = inner.locale.get();
    let gen = inner.gyro_coord.next_gen();
    inner.gyro_starting.set(true);

    let (pkt_tx, pkt_rx) = async_channel::bounded::<PhoneGyroPacket>(64);
    *inner.gyro_rx.borrow_mut() = Some(pkt_rx.clone());
    inner.gyro_rtts.borrow_mut().clear();
    inner.gyro_timestamps.borrow_mut().clear();
    inner.calib_ref_quat.set(None);
    inner.last_raw_quat.set(None);
    reset_telemetry_labels(inner);

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        while let Ok(pkt) = pkt_rx.recv().await {
            let Some(inner_ref) = inner_weak.upgrade() else {
                break;
            };
            if inner_ref.gyro_coord.current_gen() != gen {
                break;
            }
            handle_phone_gyro_packet(&inner_ref, pkt);
        }
    });

    inner
        .phone_status_pill
        .set_text(tr(locale, "启动中...", "Starting..."));
    inner.phone_toggle_btn.set_sensitive(false);

    let (res_tx, res_rx) = async_channel::bounded(1);
    let coord = inner.gyro_coord.clone();
    shared_runtime().spawn(async move {
        let res = coord.start_for_gen(gen, pkt_tx).await;
        let _ = res_tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = res_rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.gyro_coord.current_gen() != gen {
            return;
        }
        inner_ref.gyro_starting.set(false);
        inner_ref.phone_toggle_btn.set_sensitive(true);

        match res {
            Ok(Some(info)) => {
                inner_ref.gyro_running.set(info.running);
                *inner_ref.gyro_info.borrow_mut() = info;
                sync_phone_ui(&inner_ref);
            }
            Ok(None) => {
                inner_ref.gyro_running.set(false);
                *inner_ref.gyro_info.borrow_mut() = PhoneGyroBridgeInfo::default();
                sync_phone_ui(&inner_ref);
            }
            Err(err) => {
                inner_ref.gyro_running.set(false);
                *inner_ref.gyro_info.borrow_mut() = PhoneGyroBridgeInfo::default();
                sync_phone_ui(&inner_ref);
                show_toast(&inner_ref.toast_weak, &err.to_string());
            }
        }
    });
}

fn handle_phone_gyro_packet(inner: &Rc<SmartCubeInner>, pkt: PhoneGyroPacket) {
    apply_calibrated_gyro_quat(inner, pkt.quaternion);
    update_posture_labels(inner, pkt.posture);

    if let Some(mv) = pkt.r#move.as_deref() {
        apply_live_move_event(inner, mv, pkt.received_at_ms);
    }

    {
        let mut rtts = inner.gyro_rtts.borrow_mut();
        if let Some(rtt) = pkt.rtt_ms {
            if rtts.len() >= MAX_GYRO_HISTORY {
                rtts.pop_front();
            }
            rtts.push_back(rtt);
        }
    }
    {
        let mut ts = inner.gyro_timestamps.borrow_mut();
        if ts.len() >= MAX_GYRO_HISTORY {
            ts.pop_front();
        }
        ts.push_back(pkt.received_at_ms);
    }

    let rtt_vec: Vec<f64> = inner.gyro_rtts.borrow().iter().copied().collect();
    let ts_vec: Vec<u64> = inner.gyro_timestamps.borrow().iter().copied().collect();
    let metrics = compute_latency_metrics(&rtt_vec, &ts_vec);

    match (metrics.current_ms, metrics.avg_ms) {
        (Some(cur), Some(avg)) => inner
            .telemetry_rtt_val
            .set_text(&format!("{cur:.1} / {avg:.1} ms")),
        (Some(cur), None) => inner.telemetry_rtt_val.set_text(&format!("{cur:.1} ms")),
        _ => inner.telemetry_rtt_val.set_text("-- ms"),
    }
    match metrics.jitter_ms {
        Some(j) => inner.telemetry_jitter_val.set_text(&format!("{j:.1} ms")),
        None => inner.telemetry_jitter_val.set_text("-- ms"),
    }
    inner
        .telemetry_hz_val
        .set_text(&format!("{:.0} Hz", metrics.sample_rate_hz));
}

fn update_posture_labels(inner: &Rc<SmartCubeInner>, posture: sumo_core::EulerYxz) {
    inner
        .telemetry_yaw_val
        .set_text(&format!("{:.1}°", posture.yaw.to_degrees()));
    inner
        .telemetry_pitch_val
        .set_text(&format!("{:.1}°", posture.pitch.to_degrees()));
    inner
        .telemetry_roll_val
        .set_text(&format!("{:.1}°", posture.roll.to_degrees()));
}

fn trigger_ai_report_hook(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let cfg = inner.state.config();
    let default_title = tr(locale, "智能魔方复原分析", "Smart Cube Solve Analysis");
    let Some(input) = inner
        .session
        .borrow()
        .build_analysis_input(default_title, &cfg.ai)
    else {
        show_toast(
            &inner.toast_weak,
            tr(
                locale,
                "请先执行魔方步法或加载世界纪录再运行 AI 复盘",
                "Perform moves or load a World Record before running AI analysis",
            ),
        );
        return;
    };

    let cb_opt = inner.on_open_ai_report.borrow().clone();
    if let Some(cb) = cb_opt {
        cb(input);
    } else if let (Some(win), Some(overlay)) =
        (inner.window_weak.upgrade(), inner.toast_weak.upgrade())
    {
        open_ai_report_dialog(&win, &overlay, inner.state.clone(), input);
    } else {
        let msg = if locale == AppLocale::EnUs {
            format!("AI Coach dialog unavailable ({})", input.title)
        } else {
            format!("AI 复盘窗口不可用（{}）", input.title)
        };
        show_toast(&inner.toast_weak, &msg);
    }
}

fn trigger_video_export_hook(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let pal = inner.state.palette();
    let default_title = tr(locale, "素魔 · 智能魔方复原", "SuMo · Smart Cube Solve");
    let subtitle = tr(
        locale,
        "CubeBridge 3D 复原回放",
        "CubeBridge 3D Solve Replay",
    );
    let date_label = Utc::now().format("%Y-%m-%d").to_string();
    let Some(req) =
        inner
            .session
            .borrow()
            .build_video_request(default_title, subtitle, &date_label, pal)
    else {
        show_toast(
            &inner.toast_weak,
            tr(
                locale,
                "请先执行魔方步法或加载世界纪录再导出视频",
                "Perform moves or load a World Record before exporting video",
            ),
        );
        return;
    };

    let cb_opt = inner.on_open_video_export.borrow().clone();
    if let Some(cb) = cb_opt {
        cb(req);
    } else if let (Some(win), Some(overlay)) =
        (inner.window_weak.upgrade(), inner.toast_weak.upgrade())
    {
        open_video_export_dialog(
            &win,
            &overlay,
            inner.cube3d.clone(),
            VideoExportJob::from(req),
            locale,
        );
    } else {
        let msg = if locale == AppLocale::EnUs {
            format!("Video export dialog unavailable ({})", req.title)
        } else {
            format!("视频导出弹窗不可用（{}）", req.title)
        };
        show_toast(&inner.toast_weak, &msg);
    }
}

fn sync_connection_pill(inner: &Rc<SmartCubeInner>, connected_label: Option<&str>) {
    let locale = inner.locale.get();
    inner.conn_pill.remove_css_class("sumo-badge-success");
    if let Some(label) = connected_label {
        inner.conn_pill.add_css_class("sumo-badge-success");
        inner.conn_pill.set_text(label);
    } else {
        inner
            .conn_pill
            .set_text(sumo_core::t("smart.disconnected", locale));
    }
}

fn sync_solve_status_pill(inner: &Rc<SmartCubeInner>, is_solved: bool) {
    let locale = inner.locale.get();
    inner
        .solve_status_pill
        .remove_css_class("sumo-badge-success");
    if is_solved {
        inner.solve_status_pill.add_css_class("sumo-badge-success");
        inner
            .solve_status_pill
            .set_text(sumo_core::t("smart.solved", locale));
    } else {
        inner
            .solve_status_pill
            .set_text(sumo_core::t("smart.solving", locale));
    }
}

fn sync_live_ui(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let guard = inner.session.borrow();
    let is_solved = guard.cube_state().is_solved();
    sync_solve_status_pill(inner, is_solved);

    let scramble_text = if guard.scramble().trim().is_empty() {
        tr(
            locale,
            "未打乱（点击下方「WCA 打乱」开始计时复原）",
            "No scramble (click WCA Scramble to arm timer)",
        )
        .to_string()
    } else {
        guard.scramble().to_string()
    };
    inner.live_scramble_lbl.set_text(&scramble_text);

    let move_count = guard.moves().len();
    let count_text = if locale == AppLocale::EnUs {
        format!("{move_count} moves")
    } else {
        format!("{move_count} 步")
    };
    inner.live_moves_pill.set_text(&count_text);

    if let Some(done) = guard.last_completed() {
        inner
            .live_clock_lbl
            .set_text(&format_timer_ms(Some(done.duration_ms), SolvePenalty::Ok));
        inner.save_solve_btn.set_sensitive(!guard.is_saved());
    } else {
        let elapsed = guard.move_timestamps_ms().last().copied().unwrap_or(0);
        inner
            .live_clock_lbl
            .set_text(&format_timer_ms(Some(elapsed), SolvePenalty::Ok));
        inner.save_solve_btn.set_sensitive(false);
    }

    let log_text = if guard.moves().is_empty() {
        "—".to_string()
    } else {
        guard.moves().join(" ")
    };
    inner.move_log_lbl.set_text(&log_text);
}

fn sync_phone_ui(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();
    let info = inner.gyro_info.borrow().clone();

    inner.phone_toggle_btn.remove_css_class("sumo-btn-primary");
    inner.phone_toggle_btn.remove_css_class("sumo-btn-danger");
    inner
        .phone_status_pill
        .remove_css_class("sumo-badge-success");

    if info.running {
        inner.phone_toggle_btn.add_css_class("sumo-btn-danger");
        inner.phone_toggle_btn.set_label(tr(
            locale,
            "停止手机陀螺仪服务",
            "Stop Phone Gyro Server",
        ));
        inner.phone_status_pill.add_css_class("sumo-badge-success");
        let proto_label = match info.protocol {
            GyroProtocol::Https => "HTTPS",
            GyroProtocol::Http => "HTTP",
        };
        inner
            .phone_status_pill
            .set_text(&format!("{} :{}", proto_label, info.port));
        inner.phone_qr_box.set_visible(true);

        let primary_url = primary_bridge_url(&info.urls).unwrap_or_default();
        inner.phone_url_lbl.set_text(&info.urls.join("\n"));
        inner.phone_adb_lbl.set_text(&info.adb_command);

        if let Ok(svg) = generate_qr_svg(primary_url) {
            if let Some(tex) = inner.state.render_svg_texture(&svg, 180, 180) {
                inner.phone_qr_picture.set_paintable(Some(&tex));
            }
        }
    } else {
        inner.phone_toggle_btn.add_css_class("sumo-btn-primary");
        inner.phone_toggle_btn.set_label(tr(
            locale,
            "开启手机陀螺仪局域网桥接",
            "Start Phone Gyro LAN Bridge",
        ));
        inner
            .phone_status_pill
            .set_text(tr(locale, "未启动", "Stopped"));
        inner.phone_qr_box.set_visible(false);
        inner
            .phone_qr_picture
            .set_paintable(Option::<&gdk::Paintable>::None);
    }
}

fn apply_localized_labels(inner: &Rc<SmartCubeInner>) {
    let locale = inner.locale.get();

    inner
        .scan_btn
        .set_label(sumo_core::t("smart.connectBle", locale));
    inner.mac_entry.set_placeholder_text(Some(tr(
        locale,
        "MAC 盐值 (可选)",
        "MAC Salt (Optional)",
    )));
    inner
        .virtual_btn
        .set_label(sumo_core::t("smart.virtualCube", locale));
    inner
        .disconnect_btn
        .set_label(sumo_core::t("smart.disconnect", locale));
    inner.diag_btn.set_label(tr(locale, "刷新诊断", "Re-check"));
    inner.scan_hdr_lbl.set_text(tr(
        locale,
        "发现的蓝牙智能魔方（点击连接）",
        "Discovered BLE Smart Cubes",
    ));
    if inner.latest_bt_status.borrow().is_none() {
        inner.bt_diag_label.set_text(tr(
            locale,
            "进入智能魔方工作台后自动检测 Linux 蓝牙适配器状态",
            "Linux Bluetooth adapter status will be checked when active",
        ));
    }
    inner
        .stage_title_lbl
        .set_text(sumo_core::t("smart.stageTitle", locale));
    inner
        .calibrate_btn
        .set_label(sumo_core::t("smart.calibrate", locale));
    inner
        .net_title_lbl
        .set_text(sumo_core::t("smart.netTitle", locale));

    if let Some(child) = inner.right_stack.child_by_name("live") {
        inner
            .right_stack
            .page(&child)
            .set_title(tr(locale, "实时训练", "Live Training"));
    }
    if let Some(child) = inner.right_stack.child_by_name("records") {
        inner
            .right_stack
            .page(&child)
            .set_title(tr(locale, "世界纪录", "World Records"));
    }
    if let Some(child) = inner.right_stack.child_by_name("phone") {
        inner
            .right_stack
            .page(&child)
            .set_title(tr(locale, "手机陀螺仪", "Phone Gyro"));
    }

    inner
        .live_title_lbl
        .set_text(tr(locale, "实时计时 & 打乱", "Live Timing & Scramble"));
    inner
        .scramble_btn
        .set_label(tr(locale, "WCA 打乱", "WCA Scramble"));
    inner
        .reset_btn
        .set_label(sumo_core::t("common.reset", locale));
    inner
        .keypad_title_lbl
        .set_text(sumo_core::t("smart.keypadTitle", locale));
    inner
        .save_solve_btn
        .set_label(tr(locale, "保存到计时历史", "Save to History"));
    inner
        .live_ai_btn
        .set_label(sumo_core::t("smart.tabAi", locale));
    inner
        .live_export_btn
        .set_label(tr(locale, "导出视频", "Export Video"));

    inner
        .wr_play_btn
        .set_label(tr(locale, "加载至 3D 舞台并播放", "Load & Play in 3D"));
    inner
        .wr_ai_btn
        .set_label(sumo_core::t("smart.tabAi", locale));
    inner
        .wr_export_btn
        .set_label(tr(locale, "导出视频", "Export Video"));

    inner
        .phone_cal_btn
        .set_label(sumo_core::t("smart.calibrate", locale));
    inner.phone_hint_lbl.set_text(tr(
        locale,
        "同一局域网手机扫码打开（支持自签 HTTPS 真机陀螺仪与触控垫），或 USB 连接后执行右侧 adb reverse 命令。",
        "Scan QR on same LAN (self-signed HTTPS for mobile gyro + touch pad), or run adb reverse over USB.",
    ));
    inner
        .phone_copy_url_btn
        .set_tooltip_text(Some(sumo_core::t("common.copy", locale)));
    inner
        .phone_copy_adb_btn
        .set_tooltip_text(Some(sumo_core::t("common.copy", locale)));

    if inner.ble_handle.borrow().is_none() {
        sync_connection_pill(inner, None);
    }
}
