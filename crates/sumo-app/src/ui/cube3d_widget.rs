//! Hardware-accelerated `GtkGLArea` 3D MagLev cube viewport with strict on-demand tick rendering
//! (0% idle CPU when static) and graceful fallback when no GL/GLES context is available.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use sumo_core::cube::stage_mask::get_stage_goal_meta;
use sumo_core::{
    AppLocale, CubeColorPalette, CubeMode, CubeStageMask, CubeState, FormulaRecord, Quat,
};
use sumo_gl::{glow, MaglevRenderer, MaglevSceneState, MaglevViewMode, OffscreenTarget};

use crate::gl_loader::create_glow_context;
use crate::ui::dialogs::tr;

const LIGHT_CLEAR_RGBA: [f32; 4] = [0.945, 0.961, 0.976, 1.0];
const DARK_CLEAR_RGBA: [f32; 4] = [0.071, 0.094, 0.149, 1.0];
const SPEED_PRESETS: [(f32, &str); 4] =
    [(0.5, "0.5x"), (1.0, "1.0x"), (1.5, "1.5x"), (2.0, "2.0x")];

/// Returns the calibrated 3D canvas clear color matching Light or Dark theme.
pub const fn theme_clear_rgba(is_dark: bool) -> [f32; 4] {
    if is_dark {
        DARK_CLEAR_RGBA
    } else {
        LIGHT_CLEAR_RGBA
    }
}

/// Computes bounded frame delta in milliseconds (`[0.0, 50.0]`) from `FrameClock` microsecond timestamps.
pub fn clamp_frame_delta_ms(prev_us: Option<i64>, now_us: i64) -> f32 {
    match prev_us {
        Some(prev) if now_us > prev => {
            let delta_ms = (now_us - prev) as f64 / 1000.0;
            (delta_ms as f32).clamp(0.0, 50.0)
        }
        _ => 0.0,
    }
}

/// Selects the primary formula record for 3D preview and badge alignment:
/// the first non-scramble formula, falling back to the first formula only if all are scrambles.
pub fn select_primary_formula_record(formulas: &[FormulaRecord]) -> Option<&FormulaRecord> {
    formulas
        .iter()
        .find(|f| !f.is_scramble)
        .or_else(|| formulas.first())
}

/// Selects the primary non-scramble algorithm string for 3D preview, falling back to the first
/// formula (or empty string if none exist).
pub fn select_primary_formula(formulas: &[FormulaRecord]) -> String {
    let Some(f) = select_primary_formula_record(formulas) else {
        return String::new();
    };
    if f.formatted.trim().is_empty() {
        f.content.trim().to_string()
    } else {
        f.formatted.trim().to_string()
    }
}

/// Formats the timeline progress label `"{current} / {total}"`.
pub fn format_step_counter(current: usize, total: usize) -> String {
    format!("{current} / {total}")
}

struct GlResources {
    gl: glow::Context,
    renderer: MaglevRenderer,
    offscreen: Option<OffscreenTarget>,
}

type StageMaskToggledCallback = Rc<dyn Fn(bool)>;
type StateChangedCallback = Rc<dyn Fn(&CubeState)>;

struct Cube3dInner {
    gl_area: gtk4::GLArea,
    viewport_stack: gtk4::Stack,
    fallback_title: gtk4::Label,
    fallback_detail: gtk4::Label,
    scene: RefCell<MaglevSceneState>,
    gl_resources: RefCell<Option<GlResources>>,
    tick_id: RefCell<Option<gtk4::TickCallbackId>>,
    last_frame_time_us: Cell<Option<i64>>,
    drag_last_offset: Cell<(f64, f64)>,
    is_dark: Cell<bool>,
    locale: Cell<AppLocale>,
    auto_stage_mask: Cell<CubeStageMask>,
    stage_mask_enabled: Cell<bool>,
    view_mode: Cell<MaglevViewMode>,
    syncing_controls: Cell<bool>,
    last_error_msg: RefCell<Option<String>>,

    play_btn: gtk4::Button,
    prev_btn: gtk4::Button,
    next_btn: gtk4::Button,
    reset_btn: gtk4::Button,
    timeline_scale: gtk4::Scale,
    step_label: gtk4::Label,
    xray_btn: gtk4::ToggleButton,
    mask_btn: gtk4::ToggleButton,
    speed_buttons: Vec<(f32, gtk4::ToggleButton)>,
    on_stage_mask_toggled: RefCell<Option<StageMaskToggledCallback>>,
    on_state_changed: RefCell<Option<StateChangedCallback>>,
}

/// Persistent OpenGL / GLES 3.0 MagLev 3D speedcube player widget (`GtkGLArea` + transport controls).
#[derive(Clone)]
pub struct Cube3dWidget {
    root: gtk4::Box,
    inner: Rc<Cube3dInner>,
}

impl Default for Cube3dWidget {
    fn default() -> Self {
        Self::new()
    }
}

impl Cube3dWidget {
    /// Constructs a new `Cube3dWidget` with strict zero-idle-CPU tick scheduling.
    pub fn new() -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_overflow(gtk4::Overflow::Hidden);

        let viewport_stack = gtk4::Stack::new();
        viewport_stack.set_hexpand(true);
        viewport_stack.set_vexpand(true);
        viewport_stack.set_size_request(-1, 246);

        let gl_area = gtk4::GLArea::new();
        gl_area.add_css_class("sumo-cube3d-canvas");
        gl_area.set_has_depth_buffer(true);
        gl_area.set_allowed_apis(gdk::GLAPI::GL | gdk::GLAPI::GLES);
        gl_area.set_hexpand(true);
        gl_area.set_vexpand(true);
        gl_area.set_size_request(-1, 246);

        // Graceful non-GL fallback view
        let fallback_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        fallback_box.set_valign(gtk4::Align::Center);
        fallback_box.set_halign(gtk4::Align::Center);
        fallback_box.set_margin_start(14);
        fallback_box.set_margin_end(14);

        let fallback_icon = gtk4::Image::from_icon_name("applications-graphics-symbolic");
        fallback_icon.set_pixel_size(28);
        fallback_icon.add_css_class("sumo-muted");
        let fallback_title = gtk4::Label::new(Some(tr(
            AppLocale::ZhCn,
            "OpenGL 3D 视口不可用（已安全降级）",
            "OpenGL 3D Viewport Unavailable",
        )));
        fallback_title.add_css_class("heading");
        fallback_title.set_wrap(true);
        fallback_title.set_justify(gtk4::Justification::Center);

        let fallback_detail = gtk4::Label::new(None);
        fallback_detail.add_css_class("sumo-muted");
        fallback_detail.add_css_class("caption");
        fallback_detail.set_wrap(true);
        fallback_detail.set_justify(gtk4::Justification::Center);

        fallback_box.append(&fallback_icon);
        fallback_box.append(&fallback_title);
        fallback_box.append(&fallback_detail);

        viewport_stack.add_named(&gl_area, Some("gl"));
        viewport_stack.add_named(&fallback_box, Some("fallback"));
        viewport_stack.set_visible_child_name("gl");

        let viewport_overlay = gtk4::Overlay::new();
        viewport_overlay.set_hexpand(true);
        viewport_overlay.set_vexpand(true);
        viewport_overlay.set_child(Some(&viewport_stack));

        // Floating translucent Clear Glass HUD dock overlaid at bottom of 3D viewport
        let toolbar = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        toolbar.add_css_class("sumo-cube3d-toolbar");
        toolbar.add_css_class("sumo-cube3d-hud");
        toolbar.set_valign(gtk4::Align::End);
        toolbar.set_halign(gtk4::Align::Fill);

        // Row 1: Step Back | Play/Pause | Step Forward | Timeline Scale | i/N | Reset View
        let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);

        let prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        prev_btn.add_css_class("sumo-btn-ghost");
        prev_btn.add_css_class("sumo-mini-btn");

        let play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.add_css_class("sumo-btn-primary");
        play_btn.add_css_class("sumo-mini-btn");

        let next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        next_btn.add_css_class("sumo-btn-ghost");
        next_btn.add_css_class("sumo-mini-btn");

        let timeline_adj = gtk4::Adjustment::new(0.0, 0.0, 1.0, 1.0, 1.0, 0.0);
        let timeline_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&timeline_adj));
        timeline_scale.set_draw_value(false);
        timeline_scale.set_digits(0);
        timeline_scale.set_hexpand(true);
        timeline_scale.set_valign(gtk4::Align::Center);

        let step_label = gtk4::Label::new(Some("0 / 0"));
        step_label.add_css_class("caption");
        step_label.add_css_class("sumo-muted");
        step_label.set_width_chars(6);
        step_label.set_xalign(1.0);

        let reset_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
        reset_btn.add_css_class("sumo-btn-ghost");
        reset_btn.add_css_class("sumo-mini-btn");

        row1.append(&prev_btn);
        row1.append(&play_btn);
        row1.append(&next_btn);
        row1.append(&timeline_scale);
        row1.append(&step_label);
        row1.append(&reset_btn);
        toolbar.append(&row1);

        // Row 2: Speed pills (0.5x..2.0x) + Solid/X-Ray toggle + Stage Mask toggle
        let row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let speed_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        speed_box.add_css_class("sumo-segmented");
        let mut speed_buttons = Vec::with_capacity(SPEED_PRESETS.len());
        let mut speed_head: Option<gtk4::ToggleButton> = None;
        for (mult, text) in SPEED_PRESETS {
            let btn = gtk4::ToggleButton::with_label(text);
            btn.add_css_class("sumo-seg-btn");
            btn.add_css_class("sumo-mini-btn");
            if let Some(ref head) = speed_head {
                btn.set_group(Some(head));
            } else {
                speed_head = Some(btn.clone());
            }
            btn.set_active((mult - 1.0).abs() < 0.01);
            speed_box.append(&btn);
            speed_buttons.push((mult, btn));
        }
        row2.append(&speed_box);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        row2.append(&spacer);

        let xray_btn = gtk4::ToggleButton::with_label("X-Ray");
        xray_btn.add_css_class("sumo-btn-ghost");
        xray_btn.add_css_class("sumo-mini-btn");
        row2.append(&xray_btn);

        let mask_btn = gtk4::ToggleButton::new();
        mask_btn.add_css_class("sumo-btn-ghost");
        mask_btn.add_css_class("sumo-mini-btn");
        mask_btn.set_active(true);
        row2.append(&mask_btn);

        toolbar.append(&row2);
        viewport_overlay.add_overlay(&toolbar);
        root.append(&viewport_overlay);

        let inner = Rc::new(Cube3dInner {
            gl_area: gl_area.clone(),
            viewport_stack,
            fallback_title,
            fallback_detail,
            scene: RefCell::new(MaglevSceneState::new(CubeMode::Cube3x3)),
            gl_resources: RefCell::new(None),
            tick_id: RefCell::new(None),
            last_frame_time_us: Cell::new(None),
            drag_last_offset: Cell::new((0.0, 0.0)),
            is_dark: Cell::new(false),
            locale: Cell::new(AppLocale::ZhCn),
            auto_stage_mask: Cell::new(CubeStageMask::Full),
            stage_mask_enabled: Cell::new(true),
            view_mode: Cell::new(MaglevViewMode::Solid),
            syncing_controls: Cell::new(false),
            last_error_msg: RefCell::new(None),
            play_btn: play_btn.clone(),
            prev_btn: prev_btn.clone(),
            next_btn: next_btn.clone(),
            reset_btn: reset_btn.clone(),
            timeline_scale: timeline_scale.clone(),
            step_label,
            xray_btn: xray_btn.clone(),
            mask_btn: mask_btn.clone(),
            speed_buttons: speed_buttons.clone(),
            on_stage_mask_toggled: RefCell::new(None),
            on_state_changed: RefCell::new(None),
        });

        wire_gl_lifecycle(&inner);
        wire_pointer_gestures(&inner);
        wire_transport_controls(&inner);
        apply_localized_labels(&inner);
        sync_controls(&inner);

        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        root.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });

        Self { root, inner }
    }

    /// Returns the root GTK widget for mounting inside `DetailPane`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Loads `formula` for `mode`, applying `palette` and `stage_mask` (resets playback to step 0).
    pub fn load_algorithm(
        &self,
        mode: CubeMode,
        formula: &str,
        palette: CubeColorPalette,
        stage_mask: CubeStageMask,
    ) {
        self.inner.auto_stage_mask.set(stage_mask);
        let effective_mask = if self.inner.stage_mask_enabled.get() {
            stage_mask
        } else {
            CubeStageMask::Full
        };

        {
            let mut scene = self.inner.scene.borrow_mut();
            scene.set_algorithm(mode, formula);
            scene.set_palette(palette);
            scene.set_stage_mask(effective_mask);
            scene.set_view_mode(self.inner.view_mode.get());
        }

        if !self.inner.scene.borrow().is_animating() {
            cancel_tick_loop(&self.inner);
        }
        apply_localized_labels(&self.inner);
        sync_controls(&self.inner);
        notify_state_changed(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Loads an explicit pre-solution `initial_state` and forward replay `formula`.
    pub fn load_replay(&self, initial_state: &CubeState, formula: &str, palette: CubeColorPalette) {
        self.inner.auto_stage_mask.set(CubeStageMask::Full);
        {
            let mut scene = self.inner.scene.borrow_mut();
            scene.load_replay(initial_state.clone(), formula);
            scene.set_palette(palette);
            scene.set_stage_mask(CubeStageMask::Full);
            scene.set_view_mode(self.inner.view_mode.get());
        }

        if !self.inner.scene.borrow().is_animating() {
            cancel_tick_loop(&self.inner);
        }
        apply_localized_labels(&self.inner);
        sync_controls(&self.inner);
        notify_state_changed(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Starts continuous playback of the loaded algorithm or replay.
    pub fn play(&self) {
        self.inner.scene.borrow_mut().play();
        if self.inner.scene.borrow().is_animating() {
            ensure_tick_loop(&self.inner);
        }
        sync_controls(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Pauses active playback and cancels any tick loop so idle CPU stays at 0%.
    pub fn pause(&self) {
        self.inner.scene.borrow_mut().pause();
        cancel_tick_loop(&self.inner);
        sync_controls(&self.inner);
    }

    /// Animates a single live smart-cube / virtual-cube move on demand.
    pub fn apply_live_move(&self, notation: &str) {
        self.inner.scene.borrow_mut().apply_live_move(notation);
        if self.inner.scene.borrow().is_animating() {
            ensure_tick_loop(&self.inner);
        }
        sync_controls(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Sets the live cube state immediately (e.g. scrambled or reset) and schedules a single redraw.
    pub fn set_live_cube_state(&self, state: &CubeState) {
        self.inner.scene.borrow_mut().set_cube_state(state);
        if !self.inner.scene.borrow().is_animating() {
            cancel_tick_loop(&self.inner);
        }
        sync_controls(&self.inner);
        notify_state_changed(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Applies an external quaternion from phone or smart-cube gyro and triggers an on-demand redraw.
    pub fn set_external_camera_quat(&self, quat: Quat) {
        self.inner.scene.borrow_mut().set_external_camera_quat(quat);
        if !self.inner.scene.borrow().is_animating() {
            cancel_tick_loop(&self.inner);
        }
        self.inner.gl_area.queue_render();
    }

    /// Registers a listener notified whenever the discrete `CubeState` changes during replay or seek.
    pub fn set_on_state_changed(&self, cb: Rc<dyn Fn(&CubeState)>) {
        *self.inner.on_state_changed.borrow_mut() = Some(cb);
    }

    /// Updates the active 24-orientation WCA sticker color palette without resetting step progress.
    pub fn set_palette(&self, palette: CubeColorPalette) {
        self.inner.scene.borrow_mut().set_palette(palette);
        self.inner.gl_area.queue_render();
    }

    /// Updates the automatic stage mask preference and applies it immediately.
    pub fn set_stage_mask_auto_enabled(&self, enabled: bool) {
        self.inner.stage_mask_enabled.set(enabled);
        let effective = if enabled {
            self.inner.auto_stage_mask.get()
        } else {
            CubeStageMask::Full
        };
        self.inner.scene.borrow_mut().set_stage_mask(effective);
        self.inner.syncing_controls.set(true);
        self.inner.mask_btn.set_active(enabled);
        self.inner.syncing_controls.set(false);
        apply_localized_labels(&self.inner);
        self.inner.gl_area.queue_render();
    }

    /// Registers a callback invoked when the user clicks the stage-mask toggle button.
    pub fn set_on_stage_mask_toggled(&self, cb: Rc<dyn Fn(bool)>) {
        *self.inner.on_stage_mask_toggled.borrow_mut() = Some(cb);
    }

    /// Updates Light/Dark theme clear background color and schedules a single redraw.
    pub fn set_dark_mode(&self, is_dark: bool) {
        if self.inner.is_dark.replace(is_dark) != is_dark {
            self.inner.gl_area.queue_render();
        }
    }

    /// Updates UI labels and tooltips when language changes.
    pub fn set_locale(&self, locale: AppLocale) {
        if self.inner.locale.replace(locale) != locale {
            apply_localized_labels(&self.inner);
        }
    }

    /// Current playback step index (`0..=total_steps()`).
    pub fn current_step(&self) -> usize {
        self.inner.scene.borrow().current_step()
    }

    /// Total expanded move steps for the active algorithm.
    pub fn total_steps(&self) -> usize {
        self.inner.scene.borrow().total_steps()
    }

    /// Renders `scene` into a reusable offscreen OpenGL FBO at `(width, height)` by safely
    /// activating this widget's existing `GtkGLArea` context, returning top-to-bottom RGBA8 bytes.
    pub fn render_scene_offscreen_rgba(
        &self,
        scene: &MaglevSceneState,
        width: i32,
        height: i32,
        clear_rgba: [f32; 4],
    ) -> Result<Vec<u8>, String> {
        if width <= 0 || height <= 0 {
            return Err(format!(
                "invalid offscreen render dimensions: {width}x{height}"
            ));
        }
        if !self.inner.gl_area.is_realized() {
            return Err("OpenGL 3D viewport is not realized".to_string());
        }

        self.inner.gl_area.make_current();
        if let Some(err) = self.inner.gl_area.error() {
            return Err(err.to_string());
        }

        let mut res_guard = self.inner.gl_resources.borrow_mut();
        let Some(res) = res_guard.as_mut() else {
            return Err(self
                .inner
                .last_error_msg
                .borrow()
                .clone()
                .unwrap_or_else(|| "OpenGL 3D resources unavailable".to_string()));
        };

        let needs_recreate = match res.offscreen.as_ref() {
            Some(target) => target.width() != width || target.height() != height,
            None => true,
        };
        if needs_recreate {
            if let Some(old) = res.offscreen.take() {
                // SAFETY: `gl_area.make_current()` succeeded with no error, so `res.gl` is current.
                unsafe {
                    old.destroy(&res.gl);
                }
            }
            // SAFETY: `gl_area.make_current()` succeeded with no error, so `res.gl` is current.
            let target = unsafe { OffscreenTarget::new(&res.gl, width, height) }
                .map_err(|err| err.to_string())?;
            res.offscreen = Some(target);
        }

        let target = res
            .offscreen
            .as_mut()
            .ok_or_else(|| "offscreen framebuffer unavailable".to_string())?;
        // SAFETY: `target`, `res.renderer`, and `res.gl` belong to the current `GtkGLArea` context.
        unsafe { target.render_to_rgba(&res.gl, &res.renderer, scene, clear_rgba) }
            .map_err(|err| err.to_string())
    }
}

fn wire_gl_lifecycle(inner: &Rc<Cube3dInner>) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.gl_area.connect_realize(move |area| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            area.make_current();
            if let Some(err) = area.error() {
                set_gl_fallback(&inner_ref, err.to_string());
                return;
            }

            let gl = match create_glow_context() {
                Ok(gl) => gl,
                Err(err) => {
                    set_gl_fallback(&inner_ref, err);
                    return;
                }
            };

            // SAFETY: `area.make_current()` succeeded and `create_glow_context()` verified an active GL/GLES context.
            match unsafe { MaglevRenderer::new(&gl) } {
                Ok(renderer) => {
                    *inner_ref.gl_resources.borrow_mut() = Some(GlResources {
                        gl,
                        renderer,
                        offscreen: None,
                    });
                    *inner_ref.last_error_msg.borrow_mut() = None;
                    inner_ref.viewport_stack.set_visible_child_name("gl");
                }
                Err(err) => {
                    set_gl_fallback(&inner_ref, err.to_string());
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.gl_area.connect_unrealize(move |area| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            cancel_tick_loop(&inner_ref);
            let res_opt = inner_ref.gl_resources.borrow_mut().take();
            if let Some(res) = res_opt {
                area.make_current();
                if area.error().is_none() {
                    // SAFETY: Context owning `res.renderer` and `res.offscreen` was made current and has no error.
                    unsafe {
                        if let Some(offscreen) = res.offscreen {
                            offscreen.destroy(&res.gl);
                        }
                        res.renderer.destroy(&res.gl);
                    }
                }
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.gl_area.connect_render(move |area, _ctx| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let res_guard = inner_ref.gl_resources.borrow();
            let Some(res) = res_guard.as_ref() else {
                return glib::Propagation::Proceed;
            };

            let scale = area.scale_factor().max(1);
            let width = area.width().saturating_mul(scale);
            let height = area.height().saturating_mul(scale);
            let clear_rgba = theme_clear_rgba(inner_ref.is_dark.get());
            let scene = inner_ref.scene.borrow();

            // SAFETY: `res` was created inside `realize` for this `GtkGLArea`'s context, which GTK makes current during `render`.
            unsafe {
                res.renderer
                    .render(&res.gl, &scene, width, height, clear_rgba);
            }
            glib::Propagation::Stop
        });
    }
}

fn set_gl_fallback(inner: &Rc<Cube3dInner>, err_msg: String) {
    *inner.gl_resources.borrow_mut() = None;
    *inner.last_error_msg.borrow_mut() = Some(err_msg);
    apply_localized_labels(inner);
    inner.viewport_stack.set_visible_child_name("fallback");
}

fn wire_pointer_gestures(inner: &Rc<Cube3dInner>) {
    // 360-degree trackball quaternion drag rotation
    let drag = gtk4::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    {
        let inner_weak = Rc::downgrade(inner);
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                inner_ref.drag_last_offset.set((0.0, 0.0));
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let (prev_dx, prev_dy) = inner_ref.drag_last_offset.get();
            inner_ref.drag_last_offset.set((dx, dy));
            let step_dx = (dx - prev_dx) as f32;
            let step_dy = (dy - prev_dy) as f32;
            inner_ref.scene.borrow_mut().drag_rotate(step_dx, step_dy);
            inner_ref.gl_area.queue_render();
        });
    }
    inner.gl_area.add_controller(drag);

    // Scroll wheel zoom
    let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
    {
        let inner_weak = Rc::downgrade(inner);
        scroll.connect_scroll(move |_, _dx, dy| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let zoom_delta = (-dy as f32) * 0.12;
            inner_ref.scene.borrow_mut().zoom_by(zoom_delta);
            inner_ref.gl_area.queue_render();
            glib::Propagation::Stop
        });
    }
    inner.gl_area.add_controller(scroll);
}

fn wire_transport_controls(inner: &Rc<Cube3dInner>) {
    {
        let inner_weak = Rc::downgrade(inner);
        inner.play_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            {
                let mut scene = inner_ref.scene.borrow_mut();
                if scene.is_playing() {
                    scene.pause();
                } else {
                    scene.play();
                }
            }
            if inner_ref.scene.borrow().is_animating() {
                ensure_tick_loop(&inner_ref);
            }
            sync_controls(&inner_ref);
            inner_ref.gl_area.queue_render();
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.prev_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref.scene.borrow_mut().step_backward();
            if inner_ref.scene.borrow().is_animating() {
                ensure_tick_loop(&inner_ref);
            }
            sync_controls(&inner_ref);
            inner_ref.gl_area.queue_render();
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.next_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref.scene.borrow_mut().step_forward();
            if inner_ref.scene.borrow().is_animating() {
                ensure_tick_loop(&inner_ref);
            }
            sync_controls(&inner_ref);
            inner_ref.gl_area.queue_render();
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.reset_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref.scene.borrow_mut().reset_view_animated();
            if inner_ref.scene.borrow().is_animating() {
                ensure_tick_loop(&inner_ref);
            }
            inner_ref.gl_area.queue_render();
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.timeline_scale.connect_value_changed(move |scale| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing_controls.get() {
                return;
            }
            let target = scale.value().round().max(0.0) as usize;
            inner_ref.scene.borrow_mut().seek_step(target);
            if !inner_ref.scene.borrow().is_animating() {
                cancel_tick_loop(&inner_ref);
            }
            sync_controls(&inner_ref);
            notify_state_changed(&inner_ref);
            inner_ref.gl_area.queue_render();
        });
    }

    for (mult, btn) in &inner.speed_buttons {
        let inner_weak = Rc::downgrade(inner);
        let speed = *mult;
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                inner_ref.scene.borrow_mut().set_speed(speed);
            }
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.xray_btn.connect_toggled(move |toggle| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing_controls.get() {
                return;
            }
            let view_mode = if toggle.is_active() {
                MaglevViewMode::XRay
            } else {
                MaglevViewMode::Solid
            };
            inner_ref.view_mode.set(view_mode);
            inner_ref.scene.borrow_mut().set_view_mode(view_mode);
            apply_localized_labels(&inner_ref);
            inner_ref.gl_area.queue_render();
        });
    }

    {
        let inner_weak = Rc::downgrade(inner);
        inner.mask_btn.connect_toggled(move |toggle| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing_controls.get() {
                return;
            }
            let enabled = toggle.is_active();
            inner_ref.stage_mask_enabled.set(enabled);
            let effective = if enabled {
                inner_ref.auto_stage_mask.get()
            } else {
                CubeStageMask::Full
            };
            inner_ref.scene.borrow_mut().set_stage_mask(effective);
            apply_localized_labels(&inner_ref);
            inner_ref.gl_area.queue_render();
            let cb_opt = inner_ref.on_stage_mask_toggled.borrow().clone();
            if let Some(cb) = cb_opt {
                cb(enabled);
            }
        });
    }
}

fn ensure_tick_loop(inner: &Rc<Cube3dInner>) {
    if !inner.scene.borrow().is_animating() || inner.tick_id.borrow().is_some() {
        return;
    }

    inner.last_frame_time_us.set(None);
    let inner_weak = Rc::downgrade(inner);
    let tick_id = inner.gl_area.add_tick_callback(move |area, clock| {
        let Some(inner_ref) = inner_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };

        let now_us = clock.frame_time();
        let prev_us = inner_ref.last_frame_time_us.replace(Some(now_us));
        let dt_ms = clamp_frame_delta_ms(prev_us, now_us);

        let before_step = inner_ref.scene.borrow().current_step();
        let still_animating = inner_ref.scene.borrow_mut().tick(dt_ms);
        let after_step = inner_ref.scene.borrow().current_step();
        area.queue_render();
        sync_controls(&inner_ref);
        if after_step != before_step {
            notify_state_changed(&inner_ref);
        }

        if still_animating {
            glib::ControlFlow::Continue
        } else {
            *inner_ref.tick_id.borrow_mut() = None;
            inner_ref.last_frame_time_us.set(None);
            glib::ControlFlow::Break
        }
    });

    *inner.tick_id.borrow_mut() = Some(tick_id);
}

fn cancel_tick_loop(inner: &Rc<Cube3dInner>) {
    if let Some(id) = inner.tick_id.borrow_mut().take() {
        id.remove();
    }
    inner.last_frame_time_us.set(None);
}

fn notify_state_changed(inner: &Rc<Cube3dInner>) {
    let cb_opt = inner.on_state_changed.borrow().clone();
    if let Some(cb) = cb_opt {
        let st = inner.scene.borrow().cube_state().clone();
        cb(&st);
    }
}

fn sync_controls(inner: &Rc<Cube3dInner>) {
    let (current, total, is_playing) = {
        let scene = inner.scene.borrow();
        (
            scene.current_step(),
            scene.total_steps(),
            scene.is_playing(),
        )
    };
    let locale = inner.locale.get();

    inner.syncing_controls.set(true);

    let has_moves = total > 0;
    inner.play_btn.set_sensitive(has_moves);
    inner.prev_btn.set_sensitive(has_moves && current > 0);
    inner.next_btn.set_sensitive(has_moves && current < total);
    inner.timeline_scale.set_sensitive(has_moves);

    let upper = (total.max(1)) as f64;
    inner.timeline_scale.set_range(0.0, upper);
    inner.timeline_scale.set_value(current as f64);
    inner
        .step_label
        .set_text(&format_step_counter(current, total));

    let play_icon = if is_playing {
        "media-playback-pause-symbolic"
    } else {
        "media-playback-start-symbolic"
    };
    inner.play_btn.set_icon_name(play_icon);
    inner.play_btn.set_tooltip_text(Some(if is_playing {
        tr(locale, "暂停演示", "Pause")
    } else {
        tr(locale, "播放 3D 演示", "Play 3D Demo")
    }));

    inner.syncing_controls.set(false);
}

fn apply_localized_labels(inner: &Rc<Cube3dInner>) {
    let locale = inner.locale.get();
    let is_playing = inner.scene.borrow().is_playing();

    inner
        .prev_btn
        .set_tooltip_text(Some(tr(locale, "单步后退", "Step Backward")));
    inner
        .next_btn
        .set_tooltip_text(Some(tr(locale, "单步前进", "Step Forward")));
    inner.play_btn.set_tooltip_text(Some(if is_playing {
        tr(locale, "暂停演示", "Pause")
    } else {
        tr(locale, "播放 3D 演示", "Play 3D Demo")
    }));
    inner.reset_btn.set_tooltip_text(Some(tr(
        locale,
        "重置默认视角 (SLERP)",
        "Reset View (SLERP)",
    )));

    let is_xray = inner.view_mode.get() == MaglevViewMode::XRay;
    inner.xray_btn.set_label(if is_xray {
        "X-Ray"
    } else {
        tr(locale, "实心", "Solid")
    });
    inner.xray_btn.set_tooltip_text(Some(tr(
        locale,
        "切换实心外观 / 磁悬浮 X-Ray 透视内构",
        "Toggle Solid / X-Ray MagLev Core",
    )));

    let mask_enabled = inner.stage_mask_enabled.get();
    let auto_meta = get_stage_goal_meta(inner.auto_stage_mask.get());
    inner.mask_btn.set_label(if mask_enabled {
        tr(locale, "阶段灰块", "Stage Mask")
    } else {
        tr(locale, "全彩六面", "Full Color")
    });
    let mask_tip = if locale == AppLocale::EnUs {
        format!("Stage Mask ({})", auto_meta.en)
    } else {
        format!("阶段灰块遮罩（{}）", auto_meta.zh)
    };
    inner.mask_btn.set_tooltip_text(Some(&mask_tip));

    inner.fallback_title.set_text(tr(
        locale,
        "OpenGL 3D 视口不可用（已安全降级）",
        "OpenGL 3D Viewport Unavailable",
    ));
    let detail_text = inner.last_error_msg.borrow().clone().unwrap_or_default();
    inner.fallback_detail.set_text(&detail_text);
}
