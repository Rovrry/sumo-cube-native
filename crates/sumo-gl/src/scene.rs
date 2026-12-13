//! On-demand MagLev 3D scene state machine, move animation, and batched draw-instance builder.

use std::f32::consts::{FRAC_PI_2, PI};

use bytemuck::{Pod, Zeroable};
use sumo_core::{
    expand_moves_for_mode, invert_move_token, is_sticker_visible_in_stage, resolve_canonical_move,
    validate_formula, CubeColorPalette, CubeMode, CubeStageMask, CubeState, FaceDir, Quat,
};

use crate::math::{dot3, normalize3, quat_from_unit_vecs, Mat4};
use crate::mesh::CUBIE_HALF_EXTENT;

const DEFAULT_YAW: f32 = -0.58;
const DEFAULT_PITCH: f32 = 0.46;
const DEFAULT_ZOOM: f32 = 1.0;
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 2.2;
const DRAG_SENSITIVITY: f32 = 0.011;
const CAMERA_RESET_DURATION_MS: f32 = 220.0;

const STICKER_SURFACE_LIFT: f32 = CUBIE_HALF_EXTENT + 0.0025;

const PRIMARY_POM_RGBA: [f32; 4] = [235.0 / 255.0, 229.0 / 255.0, 216.0 / 255.0, 1.0];
const XRAY_SHELL_RGBA: [f32; 4] = [215.0 / 255.0, 226.0 / 255.0, 240.0 / 255.0, 0.14];
const MASKED_SLATE_RGB: [f32; 3] = [82.0 / 255.0, 94.0 / 255.0, 112.0 / 255.0];

const BALL_CORE_RGBA: [f32; 4] = [234.0 / 255.0, 228.0 / 255.0, 215.0 / 255.0, 1.0];
const MAGNET_GOLD_RGBA: [f32; 4] = [245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0, 1.0];
const MAGLEV_NORTH_RGBA: [f32; 4] = [37.0 / 255.0, 99.0 / 255.0, 235.0 / 255.0, 1.0];
const MAGLEV_SOUTH_RGBA: [f32; 4] = [239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 1.0];
const STALK_TITANIUM_RGBA: [f32; 4] = [148.0 / 255.0, 163.0 / 255.0, 184.0 / 255.0, 1.0];
const STRUT_SOLID_RGBA: [f32; 4] = [221.0 / 255.0, 214.0 / 255.0, 199.0 / 255.0, 1.0];
const STRUT_XRAY_RGBA: [f32; 4] = [203.0 / 255.0, 213.0 / 255.0, 225.0 / 255.0, 1.0];
const ARROW_SKY_RGBA: [f32; 4] = [56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0, 1.0];

/// MagLev 3D visualization mode (`Solid` flagship stickerless UV vs `XRay` translucent shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaglevViewMode {
    #[default]
    Solid,
    XRay,
}

/// Per-instance GPU payload for instanced mesh rendering (`84` bytes, tightly packed).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct DrawInstance {
    pub model: Mat4,
    pub color_rgba: [f32; 4],
    pub uv_gloss: f32,
}

/// Complete frame draw lists split between opaque hardware/shells and X-Ray translucent outer shells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneDrawBatches {
    pub opaque_cubies: Vec<DrawInstance>,
    pub opaque_stickers: Vec<DrawInstance>,
    pub opaque_spheres: Vec<DrawInstance>,
    pub opaque_rings: Vec<DrawInstance>,
    pub opaque_struts: Vec<DrawInstance>,
    pub opaque_arrows: Vec<DrawInstance>,
    pub translucent_cubies: Vec<DrawInstance>,
    pub translucent_stickers: Vec<DrawInstance>,
}

#[derive(Debug, Clone)]
struct ActiveMoveAnim {
    token: String,
    direction: i8,
    elapsed_ms: f32,
    duration_ms: f32,
    auto_continue: bool,
}

#[derive(Debug, Clone, Copy)]
struct CameraResetAnim {
    start_quat: Quat,
    start_zoom: f32,
    elapsed_ms: f32,
    duration_ms: f32,
}

#[derive(Debug, Clone, Copy)]
enum Axis3D {
    X,
    Y,
    Z,
}

impl Axis3D {
    const fn unit_vec(self) -> [f32; 3] {
        match self {
            Axis3D::X => [1.0, 0.0, 0.0],
            Axis3D::Y => [0.0, 1.0, 0.0],
            Axis3D::Z => [0.0, 0.0, 1.0],
        }
    }

    const fn ortho_pair(self) -> ([f32; 3], [f32; 3]) {
        match self {
            Axis3D::X => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Axis3D::Y => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Axis3D::Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SliceFilter {
    All,
    GeX(i8),
    LeX(i8),
    EqX(i8),
    GeY(i8),
    LeY(i8),
    EqY(i8),
    GeZ(i8),
    LeZ(i8),
    EqZ(i8),
    InnerX(i8),
    InnerY(i8),
    InnerZ(i8),
}

impl SliceFilter {
    const fn matches_coords(self, x: i8, y: i8, z: i8) -> bool {
        match self {
            SliceFilter::All => true,
            SliceFilter::GeX(v) => x >= v,
            SliceFilter::LeX(v) => x <= v,
            SliceFilter::EqX(v) => x == v,
            SliceFilter::GeY(v) => y >= v,
            SliceFilter::LeY(v) => y <= v,
            SliceFilter::EqY(v) => y == v,
            SliceFilter::GeZ(v) => z >= v,
            SliceFilter::LeZ(v) => z <= v,
            SliceFilter::EqZ(v) => z == v,
            SliceFilter::InnerX(outer) => x.abs() < outer,
            SliceFilter::InnerY(outer) => y.abs() < outer,
            SliceFilter::InnerZ(outer) => z.abs() < outer,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Move3DSpec {
    axis: Axis3D,
    angle_rad: f32,
    slice_offset: f32,
    filter: SliceFilter,
}

/// Smooth MagLev magnetic auto-alignment snap curve (`0.0 -> 0.0`, `1.0 -> 1.0`, monotonic).
pub fn ease_maglev_snap(t: f32) -> f32 {
    if !t.is_finite() {
        return 0.0;
    }
    let x = t.clamp(0.0, 1.0);
    if x < 0.78 {
        let u = x / 0.78;
        let cubic = if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) * 0.5
        };
        0.92 * cubic
    } else {
        let u = (x - 0.78) / 0.22;
        0.92 + 0.08 * (1.0 - (1.0 - u).powi(3))
    }
}

fn ease_in_out_cubic(t: f32) -> f32 {
    if !t.is_finite() {
        return 0.0;
    }
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) * 0.5
    }
}

/// Pure CPU scene state, quaternion trackball camera, and on-demand move playback state machine.
#[derive(Debug, Clone)]
pub struct MaglevSceneState {
    mode: CubeMode,
    initial_state: CubeState,
    cube_state: CubeState,
    moves: Vec<String>,
    current_step: usize,
    playing: bool,
    speed: f32,
    active_move: Option<ActiveMoveAnim>,
    camera_reset: Option<CameraResetAnim>,
    view_quat: Quat,
    zoom: f32,
    palette: CubeColorPalette,
    stage_mask: CubeStageMask,
    view_mode: MaglevViewMode,
}

impl MaglevSceneState {
    /// Creates an idle solved scene for `mode` with canonical WCA colors and isometric default view.
    pub fn new(mode: CubeMode) -> Self {
        let initial_state = CubeState::solved(mode);
        Self {
            mode,
            cube_state: initial_state.clone(),
            initial_state,
            moves: Vec::new(),
            current_step: 0,
            playing: false,
            speed: 1.0,
            active_move: None,
            camera_reset: None,
            view_quat: default_view_quat(),
            zoom: DEFAULT_ZOOM,
            palette: CubeColorPalette::canonical(),
            stage_mask: CubeStageMask::Full,
            view_mode: MaglevViewMode::Solid,
        }
    }

    /// Loads an algorithm for `mode` and prepares the initial pre-algorithm case state
    /// so playing forward step-by-step solves the case.
    pub fn set_algorithm(&mut self, mode: CubeMode, formula: &str) {
        self.mode = mode;
        self.playing = false;
        self.active_move = None;
        self.current_step = 0;

        let trimmed = formula.trim();
        if trimmed.is_empty() {
            self.moves.clear();
            self.initial_state = CubeState::solved(mode);
            self.cube_state = self.initial_state.clone();
            return;
        }

        match (
            expand_moves_for_mode(trimmed, mode),
            CubeState::from_algorithm_case(trimmed, mode, false),
        ) {
            (Ok(expanded), Ok(pre_case)) => {
                self.moves = expanded
                    .into_iter()
                    .map(|tok| resolve_canonical_move(&tok, mode))
                    .collect();
                self.initial_state = pre_case;
                self.cube_state = self.initial_state.clone();
            }
            _ => {
                self.moves.clear();
                self.initial_state = CubeState::solved(mode);
                self.cube_state = self.initial_state.clone();
            }
        }
    }

    /// Updates the active 24-orientation WCA sticker color palette.
    pub fn set_palette(&mut self, palette: CubeColorPalette) {
        self.palette = palette;
    }

    /// Updates the pedagogical stage mask (e.g. `F2l`, `Oll`, `Full`).
    pub fn set_stage_mask(&mut self, mask: CubeStageMask) {
        self.stage_mask = mask;
    }

    /// Switches between `Solid` flagship exterior and `XRay` translucent shell visualization.
    pub fn set_view_mode(&mut self, mode: MaglevViewMode) {
        self.view_mode = mode;
    }

    /// Canonical isometric default camera quaternion for resetting or calibrating gyro poses.
    pub fn default_camera_quat() -> Quat {
        default_view_quat()
    }

    /// Replaces the active cube state immediately (e.g. WCA scramble or reset) and clears active animations.
    pub fn set_cube_state(&mut self, state: &CubeState) {
        self.mode = state.mode();
        self.playing = false;
        self.active_move = None;
        self.moves.clear();
        self.current_step = 0;
        self.initial_state = state.clone();
        self.cube_state = state.clone();
    }

    /// Sets a deterministic discrete cube state plus an optional in-progress move turn
    /// (`progress` in `0.0..=1.0`) for offscreen frame rendering such as offline video export.
    pub fn set_export_frame_pose(
        &mut self,
        state: &CubeState,
        active_move_token: Option<&str>,
        progress: f32,
    ) {
        self.mode = state.mode();
        self.playing = false;
        self.camera_reset = None;
        self.moves.clear();
        self.current_step = 0;
        self.initial_state = state.clone();
        self.cube_state = state.clone();
        self.active_move = active_move_token
            .map(str::trim)
            .filter(|tok| !tok.is_empty())
            .map(|tok| {
                let canonical = resolve_canonical_move(tok, self.mode);
                let clamped = if progress.is_finite() {
                    progress.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ActiveMoveAnim {
                    token: canonical,
                    direction: 1,
                    elapsed_ms: clamped,
                    duration_ms: 1.0,
                    auto_continue: false,
                }
            });
    }

    /// Loads an explicit pre-solution `initial_state` and forward replay `formula` (e.g. World Record replay).
    pub fn load_replay(&mut self, initial_state: CubeState, formula: &str) {
        self.mode = initial_state.mode();
        self.playing = false;
        self.active_move = None;
        self.current_step = 0;
        self.initial_state = initial_state;
        self.cube_state = self.initial_state.clone();

        let trimmed = formula.trim();
        if trimmed.is_empty() {
            self.moves.clear();
            return;
        }
        match expand_moves_for_mode(trimmed, self.mode) {
            Ok(expanded) => {
                self.moves = expanded
                    .into_iter()
                    .map(|tok| resolve_canonical_move(&tok, self.mode))
                    .collect();
            }
            Err(_) => {
                self.moves.clear();
            }
        }
    }

    /// Appends and animates a single live smart-cube / virtual-cube move on demand.
    pub fn apply_live_move(&mut self, notation: &str) {
        let trimmed = notation.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(validated) = validate_formula(trimmed, self.mode) else {
            return;
        };
        let [single] = validated.tokens.as_slice() else {
            return;
        };
        let canonical = resolve_canonical_move(single, self.mode);
        self.playing = false;
        self.finalize_active_move();
        self.moves.truncate(self.current_step);
        self.moves.push(canonical.clone());
        self.start_live_move_anim(canonical);
    }

    /// Applies an external gyro orientation quaternion directly to the camera view.
    pub fn set_external_camera_quat(&mut self, quat: Quat) {
        if !quat.is_finite() {
            return;
        }
        self.camera_reset = None;
        self.view_quat = quat.normalize();
    }

    /// Applies screen-space trackball rotation around camera Y and X axes (in logical pixels).
    pub fn drag_rotate(&mut self, dx: f32, dy: f32) {
        self.camera_reset = None;
        self.view_quat = self
            .view_quat
            .apply_screen_trackball_drag(dx, dy, DRAG_SENSITIVITY);
    }

    /// Adjusts camera zoom factor clamped to `[0.5, 2.2]`.
    pub fn zoom_by(&mut self, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        self.camera_reset = None;
        self.zoom = (self.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Smoothly animates camera rotation and zoom back to the canonical isometric starting view.
    pub fn reset_view_animated(&mut self) {
        let target = default_view_quat();
        let angle = self.view_quat.angle_between(target);
        if angle <= 0.004 && (self.zoom - DEFAULT_ZOOM).abs() <= 0.004 {
            self.view_quat = target;
            self.zoom = DEFAULT_ZOOM;
            self.camera_reset = None;
            return;
        }
        self.camera_reset = Some(CameraResetAnim {
            start_quat: self.view_quat,
            start_zoom: self.zoom,
            elapsed_ms: 0.0,
            duration_ms: CAMERA_RESET_DURATION_MS,
        });
    }

    /// Starts or resumes continuous move-by-move algorithm playback.
    pub fn play(&mut self) {
        if self.moves.is_empty() {
            self.playing = false;
            return;
        }
        if self.current_step >= self.moves.len() && self.active_move.is_none() {
            self.cube_state = self.initial_state.clone();
            self.current_step = 0;
        }
        self.playing = true;
        if let Some(anim) = &mut self.active_move {
            anim.auto_continue = true;
        } else if let Some(token) = self.moves.get(self.current_step) {
            self.start_move_anim(token.clone(), 1, true);
        } else {
            self.playing = false;
        }
    }

    /// Pauses continuous playback (any active partial turn snaps cleanly to completion).
    pub fn pause(&mut self) {
        self.playing = false;
        if let Some(anim) = &mut self.active_move {
            anim.auto_continue = false;
        }
    }

    /// Advances one move forward with smooth MagLev snap animation.
    pub fn step_forward(&mut self) {
        self.playing = false;
        self.finalize_active_move();
        if let Some(token) = self.moves.get(self.current_step) {
            self.start_move_anim(token.clone(), 1, false);
        }
    }

    /// Steps one move backward by animating the inverse of the previous move.
    pub fn step_backward(&mut self) {
        self.playing = false;
        self.finalize_active_move();
        if self.current_step > 0 {
            if let Some(prev) = self.moves.get(self.current_step - 1) {
                let inv = resolve_canonical_move(&invert_move_token(prev), self.mode);
                self.start_move_anim(inv, -1, false);
            }
        }
    }

    /// Jumps immediately to step `index` (`0..=total_steps()`) and halts playback.
    pub fn seek_step(&mut self, index: usize) {
        self.playing = false;
        self.active_move = None;
        let target = index.min(self.moves.len());
        let mut state = self.initial_state.clone();
        for tok in self.moves.iter().take(target) {
            let _ = state.apply_move(tok);
        }
        self.cube_state = state;
        self.current_step = target;
    }

    /// Sets playback speed multiplier clamped to `[0.25, 4.0]`.
    pub fn set_speed(&mut self, multiplier: f32) {
        if !multiplier.is_finite() {
            return;
        }
        self.speed = multiplier.clamp(0.25, 4.0);
    }

    /// Returns `true` while any move animation or camera-reset SLERP is active.
    pub fn is_animating(&self) -> bool {
        self.active_move.is_some() || self.camera_reset.is_some()
    }

    /// Advances active move / camera animations by `dt_ms` milliseconds.
    ///
    /// Returns `true` if further frames are needed (`is_animating()`), or `false` once idle
    /// so UI render loops can immediately unregister tick callbacks (0% idle CPU).
    pub fn tick(&mut self, dt_ms: f32) -> bool {
        if !self.is_animating() {
            self.playing = false;
            return false;
        }
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return self.is_animating();
        }

        if let Some(mut cam) = self.camera_reset {
            cam.elapsed_ms += dt_ms;
            if cam.elapsed_ms >= cam.duration_ms {
                self.view_quat = default_view_quat();
                self.zoom = DEFAULT_ZOOM;
                self.camera_reset = None;
            } else {
                let t = ease_in_out_cubic(cam.elapsed_ms / cam.duration_ms);
                self.view_quat = cam.start_quat.slerp(default_view_quat(), t);
                self.zoom = cam.start_zoom + (DEFAULT_ZOOM - cam.start_zoom) * t;
                self.camera_reset = Some(cam);
            }
        }

        let mut remaining_ms = dt_ms;
        let max_iters = self.moves.len().saturating_add(2);
        for _ in 0..max_iters {
            let Some(mut anim) = self.active_move.take() else {
                break;
            };
            anim.elapsed_ms += remaining_ms;
            if anim.elapsed_ms < anim.duration_ms {
                self.active_move = Some(anim);
                break;
            }

            remaining_ms = anim.elapsed_ms - anim.duration_ms;
            self.commit_move_token(&anim.token, anim.direction);

            if anim.auto_continue && self.playing {
                if let Some(next_tok) = self.moves.get(self.current_step) {
                    self.start_move_anim(next_tok.clone(), 1, true);
                } else {
                    self.playing = false;
                    break;
                }
            } else {
                if !self.playing {
                    self.active_move = None;
                }
                break;
            }
        }

        if self.active_move.is_none() {
            self.playing = false;
        }

        self.is_animating()
    }

    /// World-space camera eye position matching the active trackball quaternion and zoom.
    pub fn camera_eye(&self) -> [f32; 3] {
        let dist = self.effective_camera_dist();
        self.view_quat.conjugate().rotate_vec3([0.0, 0.0, dist])
    }

    /// Combined view-projection matrix for the given viewport `aspect` (`width / height`).
    pub fn view_proj_matrix(&self, aspect: f32) -> Mat4 {
        self.proj_matrix(aspect).mul(self.view_matrix())
    }

    /// World-to-camera view matrix.
    pub fn view_matrix(&self) -> Mat4 {
        let dist = self.effective_camera_dist();
        Mat4::from_translation([0.0, 0.0, -dist]).mul(Mat4::from_quat(self.view_quat))
    }

    /// Camera perspective projection matrix for `aspect`.
    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        Mat4::perspective(38.0_f32.to_radians(), aspect, 0.2, 64.0)
    }

    /// Number of completed moves in `[0..=total_steps()]`.
    pub fn current_step(&self) -> usize {
        self.current_step
    }

    /// Total expanded move count for the active algorithm.
    pub fn total_steps(&self) -> usize {
        self.moves.len()
    }

    /// Returns `true` when continuous playback is active.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Current discrete cube state.
    pub fn cube_state(&self) -> &CubeState {
        &self.cube_state
    }

    /// Active puzzle dimension (`2x2`, `3x3`, or `4x4`).
    pub fn mode(&self) -> CubeMode {
        self.mode
    }

    /// Builds opaque and translucent instanced draw batches for the current frame.
    pub fn build_draw_batches(&self) -> SceneDrawBatches {
        let mut batches = SceneDrawBatches::default();
        let is_xray = self.view_mode == MaglevViewMode::XRay;
        let c_scale = coord_scale(self.mode);
        let outer = outer_grid_coord(self.mode);

        let active_anim_spec = self.active_move.as_ref().and_then(|anim| {
            let spec = parse_move_3d(&anim.token, self.mode)?;
            let eased = ease_maglev_snap(anim.elapsed_ms / anim.duration_ms);
            let angle = spec.angle_rad * eased;
            let rot = Mat4::from_quat(Quat::from_axis_angle(spec.axis.unit_vec(), angle));
            Some((spec, rot, eased))
        });

        let active_rot_for = |x: i8, y: i8, z: i8| -> Option<Mat4> {
            active_anim_spec
                .as_ref()
                .filter(|(spec, _, _)| spec.filter.matches_coords(x, y, z))
                .map(|(_, rot, _)| *rot)
        };

        // 1. Central Ball-Core + 6 Axis Stalks + 12 Dual Opposing MagLev Rings + 8 Corner Struts
        let (core_r, stalk_len, ring_in, ring_out, ring_r, strut_outer, strut_thick, cap_r) =
            core_dimensions(self.mode);

        batches.opaque_spheres.push(DrawInstance {
            model: Mat4::from_scale([core_r, core_r, core_r]),
            color_rgba: BALL_CORE_RGBA,
            uv_gloss: 0.25,
        });

        let stalk_radius = strut_thick * 1.25;
        for dir in FaceDir::ALL {
            let (nx, ny, nz) = dir.normal();
            let axis_vec = [f32::from(nx), f32::from(ny), f32::from(nz)];
            let rot_layer = active_rot_for(nx * outer, ny * outer, nz * outer);

            let stalk_base = [
                axis_vec[0] * (core_r * 0.7),
                axis_vec[1] * (core_r * 0.7),
                axis_vec[2] * (core_r * 0.7),
            ];
            let stalk_tip = [
                axis_vec[0] * stalk_len,
                axis_vec[1] * stalk_len,
                axis_vec[2] * stalk_len,
            ];
            let stalk_model = segment_matrix(stalk_base, stalk_tip, stalk_radius);
            batches.opaque_struts.push(DrawInstance {
                model: match rot_layer {
                    Some(r) => r.mul(stalk_model),
                    None => stalk_model,
                },
                color_rgba: STALK_TITANIUM_RGBA,
                uv_gloss: 0.75,
            });

            let ring_orient = Mat4::from_quat(quat_from_unit_vecs([0.0, 0.0, 1.0], axis_vec));
            let ring_scale = ring_r / 0.25;
            for (dist, color) in [(ring_in, MAGLEV_NORTH_RGBA), (ring_out, MAGLEV_SOUTH_RGBA)] {
                let offset = [axis_vec[0] * dist, axis_vec[1] * dist, axis_vec[2] * dist];
                let local_model = Mat4::from_translation(offset)
                    .mul(ring_orient)
                    .mul(Mat4::from_scale([ring_scale, ring_scale, ring_scale]));
                batches.opaque_rings.push(DrawInstance {
                    model: match rot_layer {
                        Some(r) => r.mul(local_model),
                        None => local_model,
                    },
                    color_rgba: color,
                    uv_gloss: 0.65,
                });
            }
        }

        let strut_color = if is_xray {
            STRUT_XRAY_RGBA
        } else {
            STRUT_SOLID_RGBA
        };
        let inner_r = core_r + 0.08;
        for sx in [-1_i8, 1_i8] {
            for sy in [-1_i8, 1_i8] {
                for sz in [-1_i8, 1_i8] {
                    let dir_unit = normalize3([f32::from(sx), f32::from(sy), f32::from(sz)]);
                    let p_in = [
                        dir_unit[0] * inner_r,
                        dir_unit[1] * inner_r,
                        dir_unit[2] * inner_r,
                    ];
                    let p_out = [
                        dir_unit[0] * strut_outer,
                        dir_unit[1] * strut_outer,
                        dir_unit[2] * strut_outer,
                    ];
                    let rot_layer = active_rot_for(sx * outer, sy * outer, sz * outer);

                    let strut_model = segment_matrix(p_in, p_out, strut_thick);
                    batches.opaque_struts.push(DrawInstance {
                        model: match rot_layer {
                            Some(r) => r.mul(strut_model),
                            None => strut_model,
                        },
                        color_rgba: strut_color,
                        uv_gloss: 0.25,
                    });

                    let cap_model =
                        Mat4::from_translation(p_in).mul(Mat4::from_scale([cap_r, cap_r, cap_r]));
                    batches.opaque_spheres.push(DrawInstance {
                        model: match rot_layer {
                            Some(r) => r.mul(cap_model),
                            None => cap_model,
                        },
                        color_rgba: MAGNET_GOLD_RGBA,
                        uv_gloss: 0.85,
                    });
                }
            }
        }

        // 2. Cubies & Stickers
        let cubie_color = if is_xray {
            XRAY_SHELL_RGBA
        } else {
            PRIMARY_POM_RGBA
        };
        let cubie_gloss = if is_xray { 0.35 } else { 0.15 };

        for cubie in self.cube_state.cubies() {
            let center = [
                f32::from(cubie.x) * c_scale,
                f32::from(cubie.y) * c_scale,
                f32::from(cubie.z) * c_scale,
            ];
            let rot_layer = active_rot_for(cubie.x, cubie.y, cubie.z);
            let trans = Mat4::from_translation(center);
            let cubie_model = match rot_layer {
                Some(r) => r.mul(trans),
                None => trans,
            };
            let cubie_inst = DrawInstance {
                model: cubie_model,
                color_rgba: cubie_color,
                uv_gloss: cubie_gloss,
            };
            if is_xray {
                batches.translucent_cubies.push(cubie_inst);
            } else {
                batches.opaque_cubies.push(cubie_inst);
            }

            for dir in FaceDir::ALL {
                let Some(sticker_color) = cubie.sticker(dir) else {
                    continue;
                };
                let visible =
                    is_sticker_visible_in_stage(cubie, sticker_color, self.mode, self.stage_mask);
                let rgb = if visible {
                    let [r, g, b] = self.palette.rgb(sticker_color);
                    [
                        f32::from(r) / 255.0,
                        f32::from(g) / 255.0,
                        f32::from(b) / 255.0,
                    ]
                } else {
                    MASKED_SLATE_RGB
                };
                let alpha = if is_xray {
                    if visible {
                        0.30
                    } else {
                        0.14
                    }
                } else {
                    1.0
                };
                let uv_gloss = if visible { 1.0 } else { 0.0 };

                let (nx, ny, nz) = dir.normal();
                let sticker_pos = [
                    center[0] + f32::from(nx) * STICKER_SURFACE_LIFT,
                    center[1] + f32::from(ny) * STICKER_SURFACE_LIFT,
                    center[2] + f32::from(nz) * STICKER_SURFACE_LIFT,
                ];
                let sticker_local =
                    Mat4::from_translation(sticker_pos).mul(Mat4::from_quat(face_dir_quat(dir)));
                let sticker_model = match rot_layer {
                    Some(r) => r.mul(sticker_local),
                    None => sticker_local,
                };
                let sticker_inst = DrawInstance {
                    model: sticker_model,
                    color_rgba: [rgb[0], rgb[1], rgb[2], alpha],
                    uv_gloss,
                };
                if is_xray {
                    batches.translucent_stickers.push(sticker_inst);
                } else {
                    batches.opaque_stickers.push(sticker_inst);
                }
            }
        }

        // 3. 3D Turn Direction Arrow during active move
        if let Some((spec, _, eased)) = active_anim_spec {
            if let Some(arrow_inst) = self.build_active_arrow_instance(spec, eased) {
                batches.opaque_arrows.push(arrow_inst);
            }
        }

        batches
    }

    fn effective_camera_dist(&self) -> f32 {
        let base_dist = match self.mode {
            CubeMode::Cube2x2 => 6.0,
            CubeMode::Cube3x3 => 8.2,
            CubeMode::Cube4x4 => 10.4,
        };
        base_dist / self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    fn start_move_anim(&mut self, token: String, direction: i8, auto_continue: bool) {
        let is_double = token.contains('2');
        let base_ms = if is_double { 660.0 } else { 480.0 };
        let duration_ms = (base_ms / self.speed).max(110.0);
        self.active_move = Some(ActiveMoveAnim {
            token,
            direction,
            elapsed_ms: 0.0,
            duration_ms,
            auto_continue,
        });
    }

    fn start_live_move_anim(&mut self, token: String) {
        let is_double = token.contains('2');
        let base_ms = if is_double { 190.0 } else { 130.0 };
        let duration_ms = (base_ms / self.speed).max(75.0);
        self.active_move = Some(ActiveMoveAnim {
            token,
            direction: 1,
            elapsed_ms: 0.0,
            duration_ms,
            auto_continue: false,
        });
    }

    fn finalize_active_move(&mut self) {
        if let Some(anim) = self.active_move.take() {
            self.commit_move_token(&anim.token, anim.direction);
        }
    }

    fn commit_move_token(&mut self, token: &str, direction: i8) {
        let _ = self.cube_state.apply_move(token);
        if direction >= 0 {
            self.current_step = (self.current_step + 1).min(self.moves.len());
        } else {
            self.current_step = self.current_step.saturating_sub(1);
        }
    }

    fn build_active_arrow_instance(&self, spec: Move3DSpec, eased: f32) -> Option<DrawInstance> {
        if spec.angle_rad.abs() < 1e-4 {
            return None;
        }
        let axis_vec = spec.axis.unit_vec();
        let (b1, b2) = spec.axis.ortho_pair();
        let arrow_r = match self.mode {
            CubeMode::Cube2x2 => 1.48,
            CubeMode::Cube3x3 => 2.12,
            CubeMode::Cube4x4 => 2.68,
        };
        let slice_center = [
            axis_vec[0] * spec.slice_offset,
            axis_vec[1] * spec.slice_offset,
            axis_vec[2] * spec.slice_offset,
        ];
        let eye_dir = normalize3(self.camera_eye());

        // Pick the most camera-facing angle around the turning slice
        let mut best_alpha = 0.0_f32;
        let mut best_depth = f32::NEG_INFINITY;
        const PROBES: usize = 24;
        for i in 0..PROBES {
            let alpha = (i as f32 / PROBES as f32) * std::f32::consts::TAU;
            let ca = alpha.cos();
            let sa = alpha.sin();
            let pt = [
                slice_center[0] + arrow_r * (ca * b1[0] + sa * b2[0]),
                slice_center[1] + arrow_r * (ca * b1[1] + sa * b2[1]),
                slice_center[2] + arrow_r * (ca * b1[2] + sa * b2[2]),
            ];
            let d = dot3(pt, eye_dir);
            if d > best_depth {
                best_depth = d;
                best_alpha = alpha;
            }
        }

        let alpha = best_alpha + spec.angle_rad * eased * 0.22;
        let ca = alpha.cos();
        let sa = alpha.sin();
        let radial = normalize3([
            ca * b1[0] + sa * b2[0],
            ca * b1[1] + sa * b2[1],
            ca * b1[2] + sa * b2[2],
        ]);
        let col_z = if spec.angle_rad >= 0.0 {
            axis_vec
        } else {
            [-axis_vec[0], -axis_vec[1], -axis_vec[2]]
        };
        let col_y = normalize3(crate::math::cross3(col_z, radial));

        let model = Mat4::from_translation(slice_center)
            .mul(Mat4::from_basis(radial, col_y, col_z))
            .mul(Mat4::from_scale([arrow_r, arrow_r, arrow_r]));

        Some(DrawInstance {
            model,
            color_rgba: ARROW_SKY_RGBA,
            uv_gloss: 0.4,
        })
    }
}

fn default_view_quat() -> Quat {
    Quat::from_yaw_pitch_roll(DEFAULT_YAW, DEFAULT_PITCH, 0.0)
}

const fn coord_scale(mode: CubeMode) -> f32 {
    match mode {
        CubeMode::Cube2x2 | CubeMode::Cube4x4 => 0.5,
        CubeMode::Cube3x3 => 1.0,
    }
}

const fn outer_grid_coord(mode: CubeMode) -> i8 {
    match mode {
        CubeMode::Cube2x2 | CubeMode::Cube3x3 => 1,
        CubeMode::Cube4x4 => 3,
    }
}

/// Returns `(core_r, stalk_len, ring_in, ring_out, ring_r, strut_outer, strut_thick, cap_r)`.
const fn core_dimensions(mode: CubeMode) -> (f32, f32, f32, f32, f32, f32, f32, f32) {
    match mode {
        CubeMode::Cube2x2 => (0.34, 0.72, 0.44, 0.58, 0.19, 0.74, 0.028, 0.075),
        CubeMode::Cube3x3 => (0.46, 1.12, 0.64, 0.84, 0.25, 1.18, 0.034, 0.095),
        CubeMode::Cube4x4 => (0.54, 1.45, 0.82, 1.08, 0.30, 1.56, 0.038, 0.105),
    }
}

fn segment_matrix(a: [f32; 3], b: [f32; 3], radius: f32) -> Mat4 {
    let diff = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = crate::math::length3(diff);
    if !len.is_finite() || len < 1e-6 {
        return Mat4::from_translation(a).mul(Mat4::from_scale([radius, 0.0, radius]));
    }
    let dir = [diff[0] / len, diff[1] / len, diff[2] / len];
    let q = quat_from_unit_vecs([0.0, 1.0, 0.0], dir);
    Mat4::from_translation(a)
        .mul(Mat4::from_quat(q))
        .mul(Mat4::from_scale([radius, len, radius]))
}

fn face_dir_quat(dir: FaceDir) -> Quat {
    match dir {
        FaceDir::Pz => Quat::IDENTITY,
        FaceDir::Nz => Quat::from_axis_angle([0.0, 1.0, 0.0], PI),
        FaceDir::Px => Quat::from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_2),
        FaceDir::Nx => Quat::from_axis_angle([0.0, 1.0, 0.0], -FRAC_PI_2),
        FaceDir::Py => Quat::from_axis_angle([1.0, 0.0, 0.0], -FRAC_PI_2),
        FaceDir::Ny => Quat::from_axis_angle([1.0, 0.0, 0.0], FRAC_PI_2),
    }
}

fn parse_move_3d(token: &str, mode: CubeMode) -> Option<Move3DSpec> {
    let canonical = resolve_canonical_move(token, mode);
    let (base, mult): (&str, i8) = if let Some(b) = canonical.strip_suffix("2'") {
        (b, -2)
    } else if let Some(b) = canonical.strip_suffix('2') {
        (b, 2)
    } else if let Some(b) = canonical.strip_suffix('\'') {
        (b, -1)
    } else {
        (canonical.as_str(), 1)
    };

    let outer = outer_grid_coord(mode);
    let outer_pos = match mode {
        CubeMode::Cube2x2 => 0.54,
        CubeMode::Cube3x3 => 1.04,
        CubeMode::Cube4x4 => 1.54,
    };
    let wide_thresh: i8 = if mode == CubeMode::Cube4x4 { 1 } else { 0 };
    let wide_offset: f32 = if mode == CubeMode::Cube4x4 { 1.0 } else { 0.5 };
    let inner_offset: f32 = 0.5;

    let (axis, cw_sign, slice_offset, filter): (Axis3D, i8, f32, SliceFilter) = match base {
        "R" => (Axis3D::X, -1, outer_pos, SliceFilter::GeX(outer)),
        "L" => (Axis3D::X, 1, -outer_pos, SliceFilter::LeX(-outer)),
        "U" => (Axis3D::Y, -1, outer_pos, SliceFilter::GeY(outer)),
        "D" => (Axis3D::Y, 1, -outer_pos, SliceFilter::LeY(-outer)),
        "F" => (Axis3D::Z, -1, outer_pos, SliceFilter::GeZ(outer)),
        "B" => (Axis3D::Z, 1, -outer_pos, SliceFilter::LeZ(-outer)),
        "x" => (Axis3D::X, -1, 0.0, SliceFilter::All),
        "y" => (Axis3D::Y, -1, 0.0, SliceFilter::All),
        "z" => (Axis3D::Z, -1, 0.0, SliceFilter::All),
        "r" | "Rw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::X, -1, wide_offset, SliceFilter::GeX(wide_thresh))
        }
        "l" | "Lw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::X, 1, -wide_offset, SliceFilter::LeX(-wide_thresh))
        }
        "u" | "Uw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::Y, -1, wide_offset, SliceFilter::GeY(wide_thresh))
        }
        "d" | "Dw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::Y, 1, -wide_offset, SliceFilter::LeY(-wide_thresh))
        }
        "f" | "Fw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::Z, -1, wide_offset, SliceFilter::GeZ(wide_thresh))
        }
        "b" | "Bw" if mode != CubeMode::Cube2x2 => {
            (Axis3D::Z, 1, -wide_offset, SliceFilter::LeZ(-wide_thresh))
        }
        "M" if mode != CubeMode::Cube2x2 => (Axis3D::X, 1, 0.0, SliceFilter::InnerX(outer)),
        "E" if mode != CubeMode::Cube2x2 => (Axis3D::Y, 1, 0.0, SliceFilter::InnerY(outer)),
        "S" if mode != CubeMode::Cube2x2 => (Axis3D::Z, -1, 0.0, SliceFilter::InnerZ(outer)),
        "MR" | "2R" if mode == CubeMode::Cube4x4 => {
            (Axis3D::X, -1, inner_offset, SliceFilter::EqX(1))
        }
        "ML" | "2L" if mode == CubeMode::Cube4x4 => {
            (Axis3D::X, 1, -inner_offset, SliceFilter::EqX(-1))
        }
        "MU" | "2U" if mode == CubeMode::Cube4x4 => {
            (Axis3D::Y, -1, inner_offset, SliceFilter::EqY(1))
        }
        "MD" | "2D" if mode == CubeMode::Cube4x4 => {
            (Axis3D::Y, 1, -inner_offset, SliceFilter::EqY(-1))
        }
        "MF" | "2F" if mode == CubeMode::Cube4x4 => {
            (Axis3D::Z, -1, inner_offset, SliceFilter::EqZ(1))
        }
        "MB" | "2B" if mode == CubeMode::Cube4x4 => {
            (Axis3D::Z, 1, -inner_offset, SliceFilter::EqZ(-1))
        }
        "3Rw" if mode == CubeMode::Cube4x4 => (Axis3D::X, -1, 0.5, SliceFilter::GeX(-1)),
        "3Lw" if mode == CubeMode::Cube4x4 => (Axis3D::X, 1, -0.5, SliceFilter::LeX(1)),
        "3Uw" if mode == CubeMode::Cube4x4 => (Axis3D::Y, -1, 0.5, SliceFilter::GeY(-1)),
        "3Dw" if mode == CubeMode::Cube4x4 => (Axis3D::Y, 1, -0.5, SliceFilter::LeY(1)),
        "3Fw" if mode == CubeMode::Cube4x4 => (Axis3D::Z, -1, 0.5, SliceFilter::GeZ(-1)),
        "3Bw" if mode == CubeMode::Cube4x4 => (Axis3D::Z, 1, -0.5, SliceFilter::LeZ(1)),
        _ => return None,
    };

    let quarter_turns = f32::from(cw_sign) * f32::from(mult);
    Some(Move3DSpec {
        axis,
        angle_rad: quarter_turns * FRAC_PI_2,
        slice_offset,
        filter,
    })
}
