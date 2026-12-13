//! Main application window (`1280×820`, min `960×640`) with HeaderBar, ViewSwitcher, and Ctrl+K hook.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::stage_mask::{resolve_stage_mask_for_case, CubeStageMask};
use sumo_core::{t, AppLocale, CubeMode};

use crate::app_state::{AppState, StateEvent};
use crate::theme::ThemeMode;
use crate::ui::about_dialog;
use crate::ui::cube3d_widget::{select_primary_formula, Cube3dWidget};
use crate::ui::dialogs::{show_toast, tr};
use crate::ui::legend_painter::open_legend_painter_dialog_with_options;
use crate::ui::search_dialog::open_search_dialog;
use crate::ui::settings_view::SettingsView;
use crate::ui::timer_view::{has_active_modal_or_dialog, is_text_input_focused, TimerView};
use crate::ui::workbench::WorkbenchView;

const DEFAULT_WINDOW_WIDTH: i32 = 1280;
const DEFAULT_WINDOW_HEIGHT: i32 = 820;
const MIN_WINDOW_WIDTH: i32 = 960;
const MIN_WINDOW_HEIGHT: i32 = 640;

#[derive(Clone, PartialEq, Eq)]
struct Cube3dSelectionKey {
    mode: CubeMode,
    state_id: Option<i64>,
    formula: String,
    stage: CubeStageMask,
}

/// Primary single-instance desktop window for SuMo.
pub struct MainWindow {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    view_stack: adw::ViewStack,
    workbench: WorkbenchView,
    cube3d: Cube3dWidget,
    timer_view: TimerView,
    settings_view: SettingsView,
}

impl MainWindow {
    /// Builds the main GTK4/libadwaita shell wired to shared `state`.
    pub fn new(app: &adw::Application, state: AppState) -> Self {
        let initial_cfg = state.config();
        let locale = initial_cfg.locale;

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(window_title(locale))
            .default_width(DEFAULT_WINDOW_WIDTH)
            .default_height(DEFAULT_WINDOW_HEIGHT)
            .build();
        window.set_size_request(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT);
        window.add_css_class("sumo-window");

        let toast_overlay = adw::ToastOverlay::new();
        let toolbar_view = adw::ToolbarView::new();
        let header_bar = adw::HeaderBar::new();

        let view_stack = adw::ViewStack::new();
        view_stack.set_hexpand(true);
        view_stack.set_vexpand(true);

        let workbench = WorkbenchView::new(state.clone(), &window, &toast_overlay);
        let cube3d = Cube3dWidget::new();
        cube3d.set_dark_mode(initial_cfg.theme_mode.is_dark());
        cube3d.set_locale(locale);
        cube3d.set_stage_mask_auto_enabled(initial_cfg.stage_mask_auto);
        workbench.attach_cube3d_slot(&cube3d.widget());

        let last_stage_mask_auto = Rc::new(Cell::new(initial_cfg.stage_mask_auto));
        {
            let state_clone = state.clone();
            let mask_slot = Rc::clone(&last_stage_mask_auto);
            cube3d.set_on_stage_mask_toggled(Rc::new(move |enabled| {
                mask_slot.set(enabled);
                {
                    let mut guard = state_clone.borrow_mut();
                    if guard.config.stage_mask_auto == enabled {
                        return;
                    }
                    guard.config.stage_mask_auto = enabled;
                }
                state_clone.save_config();
                state_clone.notify(StateEvent::ConfigChanged);
            }));
        }

        let last_3d_case_key: Rc<RefCell<Option<Cube3dSelectionKey>>> = Rc::new(RefCell::new(None));
        sync_cube3d_for_selection(&state, &cube3d, &last_3d_case_key);

        {
            let cube3d_clone = cube3d.clone();
            let state_clone = state.clone();
            let key_slot = Rc::clone(&last_3d_case_key);
            workbench.set_on_preview_formula(Rc::new(move |mode, formula, palette, stage| {
                let selected_id = state_clone.borrow().selected_state_id;
                *key_slot.borrow_mut() = Some(Cube3dSelectionKey {
                    mode,
                    state_id: selected_id,
                    formula: formula.clone(),
                    stage,
                });
                cube3d_clone.load_algorithm(mode, &formula, palette, stage);
            }));
        }

        {
            let state_clone = state.clone();
            let win_weak = window.downgrade();
            let toast_weak = toast_overlay.downgrade();
            workbench.set_on_open_legend_painter(Rc::new(move |state_id| {
                let Some(win) = win_weak.upgrade() else {
                    return;
                };
                let (loc, case_opt) = {
                    let guard = state_clone.borrow();
                    (
                        guard.config.locale,
                        guard.storage.get_state(state_id).ok().flatten(),
                    )
                };
                let Some(rec) = case_opt else {
                    return;
                };
                let state_for_save = state_clone.clone();
                let toast_for_save = toast_weak.clone();
                let toast_overlay_opt = toast_weak.upgrade();
                open_legend_painter_dialog_with_options(
                    &win,
                    rec.cube_mode,
                    &rec.image,
                    rec.image_type,
                    loc,
                    toast_overlay_opt.as_ref(),
                    Rc::new(move |new_image, new_image_type| {
                        let save_res = {
                            let mut guard = state_for_save.borrow_mut();
                            match guard.storage.get_state(state_id) {
                                Ok(Some(mut latest)) => {
                                    latest.image = new_image;
                                    latest.image_type = new_image_type;
                                    guard.storage.update_state(&latest)
                                }
                                Ok(None) => Err(sumo_storage::StorageError::InvalidInput(format!(
                                    "state {state_id} not found"
                                ))),
                                Err(err) => Err(err),
                            }
                        };
                        match save_res {
                            Ok(()) => {
                                state_for_save.notify(StateEvent::LibraryMutated);
                                show_toast(
                                    &toast_for_save,
                                    tr(loc, "图例已保存更新", "Legend updated"),
                                );
                            }
                            Err(err) => show_toast(&toast_for_save, &err.to_string()),
                        }
                    }),
                );
            }));
        }

        // `WorkbenchView` already subscribes to `StateEvent::LibraryMutated`, so keep `on_refresh`
        // as a no-op here to avoid double-rebuilding the workbench after imports/restores.
        let settings_view =
            SettingsView::new(state.clone(), &window, &toast_overlay, Rc::new(|| {}));
        let timer_view = TimerView::new(state.clone(), toast_overlay.clone());

        let library_page = view_stack.add_titled_with_icon(
            &workbench.widget(),
            Some("library"),
            t("nav.library", locale),
            "view-grid-symbolic",
        );

        let timer_page = view_stack.add_titled_with_icon(
            &timer_view.widget(),
            Some("timer"),
            t("nav.timer", locale),
            "preferences-system-time-symbolic",
        );

        let smart_page = view_stack.add_titled_with_icon(
            &build_stage_placeholder(
                "smart",
                t("nav.smartCube", locale),
                if locale == AppLocale::EnUs {
                    "CubeBridge BLE studio, 54-sticker 2D net, phone gyro sync, and offline video export."
                } else {
                    "CubeBridge 蓝牙智能魔方工作台、54 色展开图、手机陀螺仪与离线视频导出。"
                },
            ),
            Some("smart"),
            t("nav.smartCube", locale),
            "bluetooth-symbolic",
        );

        let settings_page = view_stack.add_titled_with_icon(
            &settings_view.widget(),
            Some("settings"),
            t("nav.settings", locale),
            "emblem-system-symbolic",
        );

        let view_switcher = adw::ViewSwitcher::new();
        view_switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
        view_switcher.set_stack(Some(&view_stack));
        header_bar.set_title_widget(Some(&view_switcher));

        // Left header controls: Search (Ctrl+K) + Quick Light/Dark toggle.
        let search_btn = gtk4::Button::from_icon_name("system-search-symbolic");
        search_btn.set_tooltip_text(Some(&search_tooltip(locale)));
        search_btn.set_action_name(Some("win.search"));
        header_bar.pack_start(&search_btn);

        let theme_btn = gtk4::Button::from_icon_name(theme_icon_name(initial_cfg.theme_mode));
        theme_btn.set_tooltip_text(Some(theme_tooltip(initial_cfg.theme_mode, locale)));
        {
            let state_clone = state.clone();
            theme_btn.connect_clicked(move |_| {
                state_clone.toggle_theme_mode();
            });
        }
        header_bar.pack_start(&theme_btn);

        // Right header menu: Search, Language toggle, About dialog.
        let menu_model = build_app_menu(locale);
        let menu_btn = gtk4::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.set_menu_model(Some(&menu_model));
        menu_btn.set_primary(true);
        header_bar.pack_end(&menu_btn);

        toolbar_view.add_top_bar(&header_bar);
        toolbar_view.set_content(Some(&view_stack));
        toast_overlay.set_child(Some(&toolbar_view));
        window.set_content(Some(&toast_overlay));

        // Actions: win.search, win.toggle-lang, win.about.
        let search_action = gio::SimpleAction::new("search", None);
        {
            let state_clone = state.clone();
            let win_weak = window.downgrade();
            let stack_weak = view_stack.downgrade();
            let wb_clone = workbench.clone();
            search_action.connect_activate(move |_, _| {
                let Some(win) = win_weak.upgrade() else {
                    return;
                };
                let stack_w = stack_weak.clone();
                let wb = wb_clone.clone();
                open_search_dialog(
                    &win,
                    state_clone.clone(),
                    Rc::new(move |mode, state_id| {
                        if let Some(stack) = stack_w.upgrade() {
                            stack.set_visible_child_name("library");
                        }
                        wb.jump_to_state(mode, state_id);
                    }),
                );
            });
        }
        window.add_action(&search_action);

        let lang_action = gio::SimpleAction::new("toggle-lang", None);
        {
            let state_clone = state.clone();
            lang_action.connect_activate(move |_, _| {
                let next = match state_clone.config().locale {
                    AppLocale::ZhCn => AppLocale::EnUs,
                    AppLocale::EnUs => AppLocale::ZhCn,
                };
                state_clone.set_locale(next);
            });
        }
        window.add_action(&lang_action);

        let about_action = gio::SimpleAction::new("about", None);
        {
            let state_clone = state.clone();
            let win_weak = window.downgrade();
            let toast_weak = toast_overlay.downgrade();
            about_action.connect_activate(move |_, _| {
                if let Some(win) = win_weak.upgrade() {
                    let overlay = toast_weak.upgrade();
                    let loc = state_clone.config().locale;
                    about_dialog::present_about_dialog(&win, loc, overlay.as_ref());
                }
            });
        }
        window.add_action(&about_action);

        // Activate TimerView strictly when the `"timer"` page is visible (0% idle CPU elsewhere).
        {
            let timer_clone = timer_view.clone();
            view_stack.connect_visible_child_name_notify(move |stack| {
                let is_timer = stack.visible_child_name().as_deref() == Some("timer");
                timer_clone.set_active(is_timer);
            });
        }

        // Window-level EventControllerKey (Capture) for WCA Spacebar hold/stop with modal & text-input guards.
        {
            let timer_key_ctrl = gtk4::EventControllerKey::new();
            timer_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            {
                let timer_clone = timer_view.clone();
                let win_weak = window.downgrade();
                timer_key_ctrl.connect_key_pressed(move |_, key, _keycode, mods| {
                    if !timer_clone.is_active() {
                        return glib::Propagation::Proceed;
                    }
                    let Some(win) = win_weak.upgrade() else {
                        return glib::Propagation::Proceed;
                    };
                    if has_active_modal_or_dialog(&win) || is_text_input_focused(&win) {
                        return glib::Propagation::Proceed;
                    }
                    timer_clone.handle_window_key_pressed(key, mods)
                });
            }
            {
                let timer_clone = timer_view.clone();
                let win_weak = window.downgrade();
                timer_key_ctrl.connect_key_released(move |_, key, _keycode, _mods| {
                    if !timer_clone.is_active() {
                        return;
                    }
                    let Some(win) = win_weak.upgrade() else {
                        return;
                    };
                    if has_active_modal_or_dialog(&win) || is_text_input_focused(&win) {
                        timer_clone.clear_held_keys();
                        return;
                    }
                    timer_clone.handle_window_key_released(key);
                });
            }
            window.add_controller(timer_key_ctrl);
        }

        // Clear any held Space/pointer state if the window loses desktop focus mid-hold.
        {
            let timer_clone = timer_view.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_active() {
                    timer_clone.clear_held_keys();
                }
            });
        }

        // Bind Ctrl+K directly on the window via ShortcutController.
        let shortcut_ctrl = gtk4::ShortcutController::new();
        shortcut_ctrl.set_scope(gtk4::ShortcutScope::Managed);
        if let Some(trigger) = gtk4::ShortcutTrigger::parse_string("<Control>k") {
            let win_weak = window.downgrade();
            let action = gtk4::CallbackAction::new(move |_, _| {
                if let Some(win) = win_weak.upgrade() {
                    let _ = WidgetExt::activate_action(&win, "win.search", None);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            shortcut_ctrl.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
        }
        window.add_controller(shortcut_ctrl);

        // React to AppState theme/locale/selection/library changes using WeakRefs to prevent cycles.
        let sub_id = {
            let win_weak = window.downgrade();
            let theme_btn_weak = theme_btn.downgrade();
            let search_btn_weak = search_btn.downgrade();
            let menu_btn_weak = menu_btn.downgrade();
            let lib_weak = library_page.downgrade();
            let timer_weak = timer_page.downgrade();
            let smart_weak = smart_page.downgrade();
            let settings_weak = settings_page.downgrade();
            let state_clone = state.clone();
            let cube3d_clone = cube3d.clone();
            let key_slot = Rc::clone(&last_3d_case_key);
            let mask_slot = Rc::clone(&last_stage_mask_auto);

            state.subscribe(move |event| {
                match event {
                    StateEvent::ThemeChanged => {
                        let cfg = state_clone.config();
                        cube3d_clone.set_dark_mode(cfg.theme_mode.is_dark());
                    }
                    StateEvent::ConfigChanged => {
                        let cfg = state_clone.config();
                        cube3d_clone.set_locale(cfg.locale);
                        cube3d_clone.set_palette(state_clone.palette());
                        if mask_slot.replace(cfg.stage_mask_auto) != cfg.stage_mask_auto {
                            cube3d_clone.set_stage_mask_auto_enabled(cfg.stage_mask_auto);
                        }
                    }
                    StateEvent::ModeChanged
                    | StateEvent::SelectionChanged
                    | StateEvent::LibraryMutated => {
                        sync_cube3d_for_selection(&state_clone, &cube3d_clone, &key_slot);
                    }
                    StateEvent::TimerMutated => {}
                }

                if !matches!(event, StateEvent::ThemeChanged | StateEvent::ConfigChanged) {
                    return;
                }
                let cfg = state_clone.config();
                let loc = cfg.locale;
                if let Some(win) = win_weak.upgrade() {
                    win.set_title(Some(window_title(loc)));
                }
                if let Some(btn) = theme_btn_weak.upgrade() {
                    btn.set_icon_name(theme_icon_name(cfg.theme_mode));
                    btn.set_tooltip_text(Some(theme_tooltip(cfg.theme_mode, loc)));
                }
                if let Some(btn) = search_btn_weak.upgrade() {
                    btn.set_tooltip_text(Some(&search_tooltip(loc)));
                }
                if let Some(btn) = menu_btn_weak.upgrade() {
                    btn.set_menu_model(Some(&build_app_menu(loc)));
                }
                if let Some(page) = lib_weak.upgrade() {
                    page.set_title(Some(t("nav.library", loc)));
                }
                if let Some(page) = timer_weak.upgrade() {
                    page.set_title(Some(t("nav.timer", loc)));
                }
                if let Some(page) = smart_weak.upgrade() {
                    page.set_title(Some(t("nav.smartCube", loc)));
                }
                if let Some(page) = settings_weak.upgrade() {
                    page.set_title(Some(t("nav.settings", loc)));
                }
            })
        };

        let sub_id_cell = Rc::new(Cell::new(Some(sub_id)));
        {
            let state_clone = state;
            let timer_clone = timer_view.clone();
            window.connect_close_request(move |_| {
                timer_clone.set_active(false);
                if let Some(id) = sub_id_cell.take() {
                    state_clone.unsubscribe(id);
                }
                glib::Propagation::Proceed
            });
        }

        Self {
            window,
            toast_overlay,
            view_stack,
            workbench,
            cube3d,
            timer_view,
            settings_view,
        }
    }

    /// Presents and focuses the window.
    pub fn present(&self) {
        self.window.present();
    }

    /// Returns a reference to the underlying `adw::ApplicationWindow`.
    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    /// Returns a reference to the root `adw::ToastOverlay`.
    pub fn toast_overlay(&self) -> &adw::ToastOverlay {
        &self.toast_overlay
    }

    /// Returns a reference to the top-level `adw::ViewStack`.
    pub fn view_stack(&self) -> &adw::ViewStack {
        &self.view_stack
    }

    /// Returns a reference to the 3-pane algorithm library [`WorkbenchView`].
    pub fn workbench(&self) -> &WorkbenchView {
        &self.workbench
    }

    /// Returns a reference to the persistent 3D MagLev viewport widget.
    pub fn cube3d(&self) -> &Cube3dWidget {
        &self.cube3d
    }

    /// Returns a reference to the WCA 1.0s hold [`TimerView`].
    pub fn timer_view(&self) -> &TimerView {
        &self.timer_view
    }

    /// Returns a reference to the [`SettingsView`].
    pub fn settings_view(&self) -> &SettingsView {
        &self.settings_view
    }
}

fn sync_cube3d_for_selection(
    state: &AppState,
    cube3d: &Cube3dWidget,
    last_key: &RefCell<Option<Cube3dSelectionKey>>,
) {
    let palette = state.palette();
    let (mode, selected_id, primary_formula, stage) = {
        let guard = state.borrow();
        let selected_id = guard.selected_state_id;
        let case_opt = selected_id.and_then(|id| guard.storage.get_state(id).ok().flatten());
        let Some(st) = case_opt else {
            let key = Cube3dSelectionKey {
                mode: guard.current_mode,
                state_id: None,
                formula: String::new(),
                stage: CubeStageMask::Full,
            };
            if *last_key.borrow() != Some(key.clone()) {
                *last_key.borrow_mut() = Some(key);
                cube3d.load_algorithm(guard.current_mode, "", palette, CubeStageMask::Full);
            } else {
                cube3d.set_palette(palette);
            }
            return;
        };

        let module_name = guard.selected_module_id.and_then(|mid| {
            guard
                .storage
                .list_modules(st.cube_mode)
                .ok()
                .and_then(|mods| mods.into_iter().find(|m| m.id == Some(mid)).map(|m| m.name))
        });
        let formulas = guard
            .storage
            .list_formulas_for_state(st.id.unwrap_or(-1))
            .unwrap_or_default();
        let primary = select_primary_formula(&formulas);
        let stage = resolve_stage_mask_for_case(
            Some(&st.code),
            st.preset_key.as_deref(),
            module_name.as_deref(),
            st.cube_mode,
        );
        (st.cube_mode, st.id, primary, stage)
    };

    let next_key = Cube3dSelectionKey {
        mode,
        state_id: selected_id,
        formula: primary_formula.clone(),
        stage,
    };
    if *last_key.borrow() != Some(next_key.clone()) {
        *last_key.borrow_mut() = Some(next_key);
        cube3d.load_algorithm(mode, &primary_formula, palette, stage);
    } else {
        cube3d.set_palette(palette);
    }
}

fn window_title(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::ZhCn => "素魔 · SuMo",
        AppLocale::EnUs => "SuMo Cube",
    }
}

fn theme_icon_name(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "weather-clear-night-symbolic",
        ThemeMode::Dark => "weather-clear-symbolic",
    }
}

fn theme_tooltip(mode: ThemeMode, locale: AppLocale) -> &'static str {
    match mode {
        ThemeMode::Light => t("nav.toggleDark", locale),
        ThemeMode::Dark => t("nav.toggleLight", locale),
    }
}

fn search_tooltip(locale: AppLocale) -> String {
    format!("{} (Ctrl+K)", t("nav.searchPlaceholder", locale))
}

fn build_app_menu(locale: AppLocale) -> gio::Menu {
    let menu = gio::Menu::new();
    let search_label = format!("{} (Ctrl+K)", t("nav.searchPlaceholder", locale));
    menu.append(Some(&search_label), Some("win.search"));
    menu.append(Some(t("nav.switchLang", locale)), Some("win.toggle-lang"));
    menu.append(Some(t("nav.about", locale)), Some("win.about"));
    menu
}

fn build_stage_placeholder(page_id: &str, title: &str, description: &str) -> gtk4::Widget {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(640);
    clamp.set_valign(gtk4::Align::Center);
    clamp.set_margin_top(24);
    clamp.set_margin_bottom(24);
    clamp.set_margin_start(24);
    clamp.set_margin_end(24);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("sumo-placeholder-card");

    let badge = gtk4::Label::new(Some(&format!("SuMo · {page_id}")));
    badge.add_css_class("sumo-pill");
    badge.add_css_class("sumo-pill-accent");
    badge.set_halign(gtk4::Align::Start);

    let heading = gtk4::Label::new(Some(title));
    heading.add_css_class("title-2");
    heading.set_halign(gtk4::Align::Start);

    let body = gtk4::Label::new(Some(description));
    body.add_css_class("sumo-secondary");
    body.set_wrap(true);
    body.set_xalign(0.0);

    card.append(&badge);
    card.append(&heading);
    card.append(&body);
    clamp.set_child(Some(&card));
    clamp.upcast()
}
