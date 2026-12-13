//! Lightweight static CubeNeko corner launcher (`0%` idle CPU, zero timers, zero eye tracking).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use sumo_core::AppLocale;
use sumo_services::audio::{play_sound_cue, SoundCue};

use crate::app_state::AppState;
use crate::ui::dialogs::tr;

const CUBENEKO_BADGE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <polygon points="12,24 18,8 28,18" fill="#f59e0b" stroke="#0f172a" stroke-width="2.5" stroke-linejoin="round"/>
  <polygon points="52,24 46,8 36,18" fill="#f59e0b" stroke="#0f172a" stroke-width="2.5" stroke-linejoin="round"/>
  <rect x="12" y="18" width="40" height="36" rx="10" fill="#fef3c7" stroke="#0f172a" stroke-width="2.5"/>
  <rect x="19" y="25" width="12" height="10" rx="2" fill="#3b82f6"/>
  <rect x="33" y="25" width="12" height="10" rx="2" fill="#ef4444"/>
  <circle cx="24" cy="30" r="2.2" fill="#0f172a"/>
  <circle cx="40" cy="30" r="2.2" fill="#0f172a"/>
  <path d="M27 42 Q32 46 37 42" fill="none" stroke="#0f172a" stroke-width="2.4" stroke-linecap="round"/>
  <rect x="21" y="47" width="22" height="4" rx="2" fill="#10b981"/>
</svg>"##;

/// Localized tooltip shown on the floating CubeNeko launcher button.
pub const fn mascot_tooltip(locale: AppLocale) -> &'static str {
    tr(
        locale,
        "CubeNeko 快捷助手（纯点击 · 0% 空闲占用）",
        "CubeNeko Quick Launcher (Click-only · 0% idle CPU)",
    )
}

struct MascotInner {
    state: AppState,
    locale: Cell<AppLocale>,
    fab_btn: gtk4::Button,
    popover: gtk4::Popover,
    title_lbl: gtk4::Label,
    subtitle_lbl: gtk4::Label,
    timer_btn: gtk4::Button,
    smart_btn: gtk4::Button,
    search_btn: gtk4::Button,
    hide_btn: gtk4::Button,
}

/// Static floating CubeNeko corner launcher mounted in `MainWindow`'s root `gtk4::Overlay`.
#[derive(Clone)]
pub struct MascotOverlay {
    root: gtk4::Box,
    inner: Rc<MascotInner>,
}

impl MascotOverlay {
    /// Builds the lightweight corner launcher wired to navigation and search callbacks.
    ///
    /// Strictly zero idle CPU: contains no `timeout_add`, no `add_tick_callback`, and no
    /// pointer motion eye-tracking controller.
    pub fn new(state: AppState, on_navigate: Rc<dyn Fn(&str)>, on_search: Rc<dyn Fn()>) -> Self {
        let cfg = state.config();
        let locale = cfg.locale;

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.set_halign(gtk4::Align::End);
        root.set_valign(gtk4::Align::End);
        root.set_margin_end(20);
        root.set_margin_bottom(20);
        root.set_visible(cfg.mascot_enabled);

        let fab_btn = gtk4::Button::new();
        fab_btn.add_css_class("sumo-mascot-fab");
        fab_btn.set_tooltip_text(Some(mascot_tooltip(locale)));

        if let Some(tex) = state.render_svg_texture(CUBENEKO_BADGE_SVG, 30, 30) {
            let img = gtk4::Image::from_paintable(Some(&tex));
            img.set_pixel_size(30);
            fab_btn.set_child(Some(&img));
        } else {
            let fallback_lbl = gtk4::Label::new(Some("Neko"));
            fallback_lbl.add_css_class("heading");
            fab_btn.set_child(Some(&fallback_lbl));
        }

        let popover = gtk4::Popover::new();
        popover.set_parent(&fab_btn);
        popover.set_position(gtk4::PositionType::Top);
        popover.set_has_arrow(true);

        let pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        pop_box.add_css_class("sumo-mascot-popover");
        pop_box.set_size_request(210, -1);

        let title_lbl = gtk4::Label::new(None);
        title_lbl.add_css_class("heading");
        title_lbl.set_xalign(0.0);
        pop_box.append(&title_lbl);

        let subtitle_lbl = gtk4::Label::new(None);
        subtitle_lbl.add_css_class("caption");
        subtitle_lbl.add_css_class("sumo-muted");
        subtitle_lbl.set_xalign(0.0);
        pop_box.append(&subtitle_lbl);

        let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        sep.set_margin_top(2);
        sep.set_margin_bottom(2);
        pop_box.append(&sep);

        let timer_btn = gtk4::Button::new();
        timer_btn.add_css_class("sumo-btn-ghost");
        pop_box.append(&timer_btn);

        let smart_btn = gtk4::Button::new();
        smart_btn.add_css_class("sumo-btn-ghost");
        pop_box.append(&smart_btn);

        let search_btn = gtk4::Button::new();
        search_btn.add_css_class("sumo-btn-ghost");
        pop_box.append(&search_btn);

        let hide_btn = gtk4::Button::new();
        hide_btn.add_css_class("sumo-btn-danger");
        pop_box.append(&hide_btn);

        popover.set_child(Some(&pop_box));
        root.append(&fab_btn);

        let inner = Rc::new(MascotInner {
            state: state.clone(),
            locale: Cell::new(locale),
            fab_btn: fab_btn.clone(),
            popover: popover.clone(),
            title_lbl,
            subtitle_lbl,
            timer_btn: timer_btn.clone(),
            smart_btn: smart_btn.clone(),
            search_btn: search_btn.clone(),
            hide_btn: hide_btn.clone(),
        });

        apply_mascot_labels(&inner);

        {
            let inner_weak = Rc::downgrade(&inner);
            fab_btn.connect_clicked(move |_| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                let sound_enabled = inner_ref.state.config().sound_enabled;
                play_sound_cue(SoundCue::MascotClick, sound_enabled);
                inner_ref.popover.popup();
            });
        }

        {
            let pop_w = popover.downgrade();
            let nav = Rc::clone(&on_navigate);
            timer_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_w.upgrade() {
                    pop.popdown();
                }
                nav("timer");
            });
        }

        {
            let pop_w = popover.downgrade();
            smart_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_w.upgrade() {
                    pop.popdown();
                }
                on_navigate("smart");
            });
        }

        {
            let pop_w = popover.downgrade();
            search_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_w.upgrade() {
                    pop.popdown();
                }
                on_search();
            });
        }

        {
            let inner_weak = Rc::downgrade(&inner);
            hide_btn.connect_clicked(move |_| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                inner_ref.popover.popdown();
                inner_ref.state.set_mascot_enabled(false);
            });
        }

        {
            let pop_for_destroy = popover;
            root.connect_destroy(move |_| {
                pop_for_destroy.unparent();
            });
        }

        Self { root, inner }
    }

    /// Returns the root overlay widget for `gtk4::Overlay::add_overlay`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Shows or hides the floating launcher (`false` keeps it completely hidden and idle).
    pub fn set_visible_enabled(&self, enabled: bool) {
        if !enabled {
            self.inner.popover.popdown();
        }
        self.root.set_visible(enabled);
    }

    /// Updates localized button labels when the user switches UI language.
    pub fn set_locale(&self, locale: AppLocale) {
        if self.inner.locale.replace(locale) != locale {
            apply_mascot_labels(&self.inner);
        }
    }
}

fn apply_mascot_labels(inner: &Rc<MascotInner>) {
    let locale = inner.locale.get();
    inner.fab_btn.set_tooltip_text(Some(mascot_tooltip(locale)));
    inner
        .title_lbl
        .set_text(tr(locale, "CubeNeko 快捷助手", "CubeNeko Launcher"));
    inner.subtitle_lbl.set_text(tr(
        locale,
        "0% 空闲 CPU · 仅点击响应",
        "0% idle CPU · Click-only",
    ));
    inner
        .timer_btn
        .set_label(tr(locale, "前往训练计时器", "Go to Timer"));
    inner
        .smart_btn
        .set_label(tr(locale, "前往智能魔方", "Go to Smart Cube"));
    inner
        .search_btn
        .set_label(tr(locale, "全局搜索 (Ctrl+K)", "Global Search (Ctrl+K)"));
    inner
        .hide_btn
        .set_label(tr(locale, "隐藏悬浮助手", "Hide Assistant"));
}
