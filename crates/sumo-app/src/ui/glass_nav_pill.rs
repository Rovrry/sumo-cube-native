//! Floating Liquid Glass navigation capsule (`GlassNavPill`) with native `adw::SpringAnimation`
//! sliding lens indicator, velocity preservation on rapid clicks, and automatic 0% idle CPU settle.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

/// Snappy Apple-style spring physics constants (`damping_ratio`, `mass`, `stiffness`).
pub const NAV_SPRING_DAMPING_RATIO: f64 = 0.84;
pub const NAV_SPRING_MASS: f64 = 1.0;
pub const NAV_SPRING_STIFFNESS: f64 = 460.0;

/// Horizontal sliding lens geometry relative to the navigation button track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LensRect {
    pub x: f64,
    pub width: f64,
    pub height: f64,
}

/// Interpolates lens geometry from `from` to `to` at `progress` (supports subtle spring overshoot).
pub fn interpolate_lens_rect(from: LensRect, to: LensRect, progress: f64) -> LensRect {
    let width = (from.width + (to.width - from.width) * progress).max(1.0);
    let height = (from.height + (to.height - from.height) * progress).max(1.0);
    LensRect {
        x: from.x + (to.x - from.x) * progress,
        width,
        height,
    }
}

/// Converts a previous animation's pixel velocity into normalized `[0 -> 1]` initial velocity
/// for a new target transition, clamped to prevent instability on rapid double-clicks.
pub fn compute_normalized_initial_velocity(prev_pixel_velocity: f64, new_delta_x: f64) -> f64 {
    if !prev_pixel_velocity.is_finite() || !new_delta_x.is_finite() || new_delta_x.abs() < 1.0 {
        return 0.0;
    }
    (prev_pixel_velocity / new_delta_x).clamp(-8.0, 8.0)
}

struct NavTabEntry {
    id: &'static str,
    button: gtk4::Button,
    label: gtk4::Label,
}

struct ActiveSpring {
    anim: adw::SpringAnimation,
    delta_x: f64,
}

struct GlassNavInner {
    lens_layer: gtk4::Fixed,
    lens_widget: gtk4::Box,
    track: gtk4::Box,
    tabs: Vec<NavTabEntry>,
    active_id: RefCell<String>,
    current_rect: Cell<Option<LensRect>>,
    active_spring: RefCell<Option<ActiveSpring>>,
}

/// Floating pill navigation bar with a physically animated glass lens indicator.
#[derive(Clone)]
pub struct GlassNavPill {
    root: gtk4::Overlay,
    inner: Rc<GlassNavInner>,
}

impl GlassNavPill {
    /// Constructs a `GlassNavPill` from `(page_id, label, icon_name)` descriptors.
    pub fn new(items: &[(&'static str, &str, &str)], on_select: Rc<dyn Fn(&str)>) -> Self {
        let root = gtk4::Overlay::new();
        root.add_css_class("sumo-glass-capsule");
        root.add_css_class("sumo-nav-pill");
        root.set_valign(gtk4::Align::Center);

        // Background layer drawn behind buttons (Fixed allocates child at animated x/width).
        let lens_layer = gtk4::Fixed::new();
        lens_layer.set_can_target(false);
        lens_layer.set_hexpand(true);
        lens_layer.set_vexpand(true);

        let lens_widget = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        lens_widget.add_css_class("sumo-nav-lens");
        lens_widget.set_can_target(false);
        lens_widget.set_visible(false);
        lens_layer.put(&lens_widget, 0.0, 0.0);
        root.set_child(Some(&lens_layer));

        // Interactive button track layered above the glass lens, driving overlay measurement.
        let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        track.add_css_class("sumo-nav-track");
        root.add_overlay(&track);
        root.set_measure_overlay(&track, true);
        root.set_clip_overlay(&track, false);

        let mut tabs = Vec::with_capacity(items.len());
        let initial_id = items.first().map_or("library", |(id, _, _)| *id);

        for (idx, &(id, text, icon_name)) in items.iter().enumerate() {
            let btn = gtk4::Button::new();
            btn.add_css_class("flat");
            btn.add_css_class("sumo-nav-tab");
            if idx == 0 {
                btn.add_css_class("active");
            }

            let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            hbox.set_halign(gtk4::Align::Center);
            hbox.set_valign(gtk4::Align::Center);

            let icon = gtk4::Image::from_icon_name(icon_name);
            icon.set_pixel_size(15);
            let label = gtk4::Label::new(Some(text));
            hbox.append(&icon);
            hbox.append(&label);
            btn.set_child(Some(&hbox));

            let select_cb = Rc::clone(&on_select);
            btn.connect_clicked(move |_| {
                select_cb(id);
            });

            track.append(&btn);
            tabs.push(NavTabEntry {
                id,
                button: btn,
                label,
            });
        }

        let inner = Rc::new(GlassNavInner {
            lens_layer,
            lens_widget,
            track: track.clone(),
            tabs,
            active_id: RefCell::new(initial_id.to_string()),
            current_rect: Cell::new(None),
            active_spring: RefCell::new(None),
        });

        // Snap the glass lens once the headerbar completes its first allocation on map.
        {
            let inner_weak = Rc::downgrade(&inner);
            track.connect_map(move |_| {
                let inner_idle = inner_weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(inner_ref) = inner_idle.upgrade() {
                        let active = inner_ref.active_id.borrow().clone();
                        move_lens_to(&inner_ref, &active, false);
                    }
                });
            });
        }

        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        root.connect_destroy(move |_| {
            if let Some(inner_ref) = keep.borrow_mut().take() {
                cancel_active_spring(&inner_ref);
            }
        });

        Self { root, inner }
    }

    /// Returns the root GTK widget for mounting in `adw::HeaderBar::set_title_widget`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Sets the active tab by `page_id`, animating the glass lens with spring physics when `animate` is `true`.
    pub fn set_active_page(&self, page_id: &str, animate: bool) {
        let changed = {
            let mut active = self.inner.active_id.borrow_mut();
            if *active == page_id {
                false
            } else {
                *active = page_id.to_string();
                true
            }
        };

        for entry in &self.inner.tabs {
            if entry.id == page_id {
                entry.button.add_css_class("active");
            } else {
                entry.button.remove_css_class("active");
            }
        }

        if changed || self.inner.current_rect.get().is_none() {
            move_lens_to(&self.inner, page_id, animate);
        }
    }

    /// Updates localized tab labels and re-aligns the lens without jarring motion after relayout.
    pub fn set_labels(&self, labels: &[(&str, &str)]) {
        for &(id, text) in labels {
            if let Some(entry) = self.inner.tabs.iter().find(|e| e.id == id) {
                entry.label.set_text(text);
            }
        }
        let inner_weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_once(move || {
            if let Some(inner_ref) = inner_weak.upgrade() {
                let active = inner_ref.active_id.borrow().clone();
                move_lens_to(&inner_ref, &active, false);
            }
        });
    }
}

fn measure_tab_rect(inner: &GlassNavInner, page_id: &str) -> Option<LensRect> {
    let entry = inner.tabs.iter().find(|e| e.id == page_id)?;
    let bounds = entry.button.compute_bounds(&inner.track)?;
    let width = f64::from(bounds.width());
    let height = f64::from(bounds.height());
    if width < 2.0 || height < 2.0 {
        return None;
    }
    Some(LensRect {
        x: f64::from(bounds.x()),
        width,
        height,
    })
}

fn apply_lens_rect(inner: &GlassNavInner, rect: LensRect) {
    inner.lens_widget.set_size_request(
        rect.width.round().max(1.0) as i32,
        rect.height.round().max(1.0) as i32,
    );
    inner.lens_layer.move_(&inner.lens_widget, rect.x, 0.0);
    if !inner.lens_widget.is_visible() {
        inner.lens_widget.set_visible(true);
    }
    inner.current_rect.set(Some(rect));
}

fn cancel_active_spring(inner: &GlassNavInner) -> f64 {
    let Some(prev) = inner.active_spring.borrow_mut().take() else {
        return 0.0;
    };
    let pixel_velocity = prev.anim.velocity() * prev.delta_x;
    prev.anim.pause();
    pixel_velocity
}

fn animations_enabled() -> bool {
    gtk4::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations())
}

fn move_lens_to(inner: &Rc<GlassNavInner>, page_id: &str, animate: bool) {
    let Some(target_rect) = measure_tab_rect(inner, page_id) else {
        return;
    };

    let prev_pixel_velocity = cancel_active_spring(inner);
    let from_opt = inner.current_rect.get();

    if !animate || !animations_enabled() {
        apply_lens_rect(inner, target_rect);
        return;
    }

    let Some(from_rect) = from_opt else {
        apply_lens_rect(inner, target_rect);
        return;
    };

    let delta_x = target_rect.x - from_rect.x;
    let delta_w = target_rect.width - from_rect.width;
    if delta_x.abs() < 0.5 && delta_w.abs() < 0.5 {
        apply_lens_rect(inner, target_rect);
        return;
    }

    let initial_velocity = compute_normalized_initial_velocity(prev_pixel_velocity, delta_x);
    let params = adw::SpringParams::new(
        NAV_SPRING_DAMPING_RATIO,
        NAV_SPRING_MASS,
        NAV_SPRING_STIFFNESS,
    );

    let inner_step = Rc::downgrade(inner);
    let target = adw::CallbackAnimationTarget::new(move |progress| {
        if let Some(inner_ref) = inner_step.upgrade() {
            let rect = interpolate_lens_rect(from_rect, target_rect, progress);
            apply_lens_rect(&inner_ref, rect);
        }
    });

    let anim = adw::SpringAnimation::builder()
        .widget(&inner.track)
        .value_from(0.0)
        .value_to(1.0)
        .spring_params(&params)
        .initial_velocity(initial_velocity)
        .target(&target)
        .build();

    let inner_done = Rc::downgrade(inner);
    anim.connect_done(move |finished| {
        if let Some(inner_ref) = inner_done.upgrade() {
            let should_clear = inner_ref
                .active_spring
                .borrow()
                .as_ref()
                .is_some_and(|slot| &slot.anim == finished);
            if should_clear {
                inner_ref.active_spring.borrow_mut().take();
                apply_lens_rect(&inner_ref, target_rect);
            }
        }
    });

    *inner.active_spring.borrow_mut() = Some(ActiveSpring {
        anim: anim.clone(),
        delta_x,
    });
    anim.play();
}
