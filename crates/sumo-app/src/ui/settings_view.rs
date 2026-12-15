//! Settings, theme appearance, bilingual switcher, and JSON/snapshot backup management view.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chrono::Utc;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::analyzer::{AiApiProtocol, AiThinkingDepth, PauseThresholdMode};
use sumo_core::{AppLocale, BackupRecord, CubeMode};
use sumo_services::ai_gateway::{
    fetch_gateway_models, test_gateway_connection, validate_ai_endpoint_url, AiGatewayError,
    AiModelInfo,
};
use sumo_services::audio::{play_sound_cue, SoundCue};
use sumo_services::secrets::{mask_api_key, SecretBackendKind, SecretError, SecretStore};

use crate::app_state::{AppState, StateEvent};
use crate::config::{AiSettingsConfig, CaseCardScale};
use crate::runtime::shared_runtime;
use crate::theme::{AccentTheme, ThemeMode};
use crate::ui::dialogs::{
    attach_dialog_toast_overlay, clear_box_children, present_destructive_confirm, show_toast, tr,
};

/// Built-in AI gateway provider preset for one-click endpoint configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiProviderPreset {
    pub id: &'static str,
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub protocol: AiApiProtocol,
    pub base_url: &'static str,
    pub default_model: &'static str,
}

/// Curated AI provider presets whose Base URLs strictly pass [`validate_ai_endpoint_url`].
pub const AI_PROVIDER_PRESETS: &[AiProviderPreset] = &[
    AiProviderPreset {
        id: "deepseek",
        label_zh: "DeepSeek",
        label_en: "DeepSeek",
        protocol: AiApiProtocol::OpenaiCompat,
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
    },
    AiProviderPreset {
        id: "openai",
        label_zh: "OpenAI",
        label_en: "OpenAI",
        protocol: AiApiProtocol::OpenaiCompat,
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
    },
    AiProviderPreset {
        id: "anthropic",
        label_zh: "Anthropic (Claude)",
        label_en: "Anthropic (Claude)",
        protocol: AiApiProtocol::Anthropic,
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-3-5-sonnet-latest",
    },
    AiProviderPreset {
        id: "ollama",
        label_zh: "本地 Ollama",
        label_en: "Local Ollama",
        protocol: AiApiProtocol::Ollama,
        base_url: "http://127.0.0.1:11434/v1",
        default_model: "qwen3:8b",
    },
];

/// Settings & Backup management page mounted inside `MainWindow`'s `ViewStack`.
#[derive(Clone)]
pub struct SettingsView {
    root: gtk4::ScrolledWindow,
    inner: Rc<SettingsInner>,
}

type SettingsUiKey = (ThemeMode, AccentTheme, AppLocale, CaseCardScale, bool);

struct AiControlsHandle {
    preset_id: Cell<&'static str>,
    protocol: Cell<AiApiProtocol>,
    thinking_depth: Cell<AiThinkingDepth>,
    pause_mode: Cell<PauseThresholdMode>,
    enable_switch: gtk4::Switch,
    preset_buttons: Vec<(&'static str, gtk4::Button)>,
    protocol_buttons: Vec<(AiApiProtocol, gtk4::ToggleButton)>,
    base_url_entry: gtk4::Entry,
    url_feedback_lbl: gtk4::Label,
    model_entry: gtk4::Entry,
    fetch_models_btn: gtk4::Button,
    models_popover: gtk4::Popover,
    models_list: gtk4::ListBox,
    api_key_entry: gtk4::PasswordEntry,
    key_status_lbl: gtk4::Label,
    secret_backend_badge: gtk4::Label,
    insecure_fallback_switch: gtk4::Switch,
    pause_ms_spin: gtk4::SpinButton,
    test_conn_btn: gtk4::Button,
    action_status_lbl: gtk4::Label,
}

struct SettingsInner {
    state: AppState,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    on_refresh: Rc<dyn Fn()>,
    content_box: gtk4::Box,
    syncing: Cell<bool>,
    ui_gen: Cell<u64>,
    last_rendered_key: Cell<Option<SettingsUiKey>>,
    ai_controls: RefCell<Option<Rc<AiControlsHandle>>>,
    sound_switch: RefCell<Option<gtk4::Switch>>,
    mascot_switch: RefCell<Option<gtk4::Switch>>,
    reduce_transparency_switch: RefCell<Option<gtk4::Switch>>,
}

impl SettingsView {
    /// Builds the Settings & Backup view wired to `state`, `window`, `toast_overlay`, and `on_refresh`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
        on_refresh: Rc<dyn Fn()>,
    ) -> Self {
        let root = gtk4::ScrolledWindow::new();
        root.add_css_class("sumo-canvas");
        root.add_css_class("sumo-settings-scroll");
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(820);
        clamp.set_margin_top(14);
        clamp.set_margin_bottom(28);
        clamp.set_margin_start(20);
        clamp.set_margin_end(20);

        let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
        clamp.set_child(Some(&content_box));
        root.set_child(Some(&clamp));

        let inner = Rc::new(SettingsInner {
            state: state.clone(),
            window_weak: window.downgrade(),
            toast_weak: toast_overlay.downgrade(),
            on_refresh,
            content_box,
            syncing: Cell::new(false),
            ui_gen: Cell::new(0),
            last_rendered_key: Cell::new(None),
            ai_controls: RefCell::new(None),
            sound_switch: RefCell::new(None),
            mascot_switch: RefCell::new(None),
            reduce_transparency_switch: RefCell::new(None),
        });

        let sub_id = {
            let inner_weak = Rc::downgrade(&inner);
            state.subscribe(move |event| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                match event {
                    StateEvent::LibraryMutated => {
                        rebuild_settings_ui(&inner_ref);
                    }
                    StateEvent::ThemeChanged | StateEvent::ConfigChanged => {
                        let cfg = inner_ref.state.config();
                        let key = (
                            cfg.theme_mode,
                            cfg.accent_theme,
                            cfg.locale,
                            cfg.case_card_scale,
                            cfg.reduce_transparency,
                        );
                        if inner_ref.last_rendered_key.get() != Some(key) {
                            rebuild_settings_ui(&inner_ref);
                        } else {
                            sync_dynamic_toggles(&inner_ref, &cfg);
                        }
                    }
                    _ => {}
                }
            })
        };

        let sub_slot = Rc::new(Cell::new(Some(sub_id)));
        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        {
            let state_clone = state;
            let inner_weak = Rc::downgrade(&inner);
            root.connect_destroy(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    inner_ref.ui_gen.set(inner_ref.ui_gen.get().wrapping_add(1));
                }
                if let Some(id) = sub_slot.take() {
                    state_clone.unsubscribe(id);
                }
                keep.borrow_mut().take();
            });
        }

        let view = Self { root, inner };
        rebuild_settings_ui(&view.inner);
        view
    }

    /// Returns the root widget for mounting in `MainWindow`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Rebuilds the settings UI from the latest `AppState`.
    pub fn refresh(&self) {
        rebuild_settings_ui(&self.inner);
    }
}

fn rebuild_settings_ui(inner: &Rc<SettingsInner>) {
    if inner.syncing.get() {
        return;
    }
    inner.syncing.set(true);
    inner.ui_gen.set(inner.ui_gen.get().wrapping_add(1));
    *inner.ai_controls.borrow_mut() = None;
    *inner.sound_switch.borrow_mut() = None;
    *inner.mascot_switch.borrow_mut() = None;
    *inner.reduce_transparency_switch.borrow_mut() = None;

    let (cfg, backups) = {
        let guard = inner.state.borrow();
        let backups = guard.storage.list_backups().unwrap_or_default();
        (guard.config.clone(), backups)
    };
    let locale = cfg.locale;
    inner.last_rendered_key.set(Some((
        cfg.theme_mode,
        cfg.accent_theme,
        cfg.locale,
        cfg.case_card_scale,
        cfg.reduce_transparency,
    )));

    clear_box_children(&inner.content_box);

    // Page header
    let hdr = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let title_lbl = gtk4::Label::new(Some(sumo_core::t("settings.title", locale)));
    title_lbl.add_css_class("title-2");
    title_lbl.set_xalign(0.0);
    let sub_lbl = gtk4::Label::new(Some(sumo_core::t("settings.subtitle", locale)));
    sub_lbl.add_css_class("sumo-secondary");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_wrap(true);
    hdr.append(&title_lbl);
    hdr.append(&sub_lbl);
    inner.content_box.append(&hdr);

    // 1. Language Group
    let lang_group = build_pref_group(
        sumo_core::t("settings.languageTitle", locale),
        Some(sumo_core::t("settings.languageHint", locale)),
    );
    let lang_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    lang_row.add_css_class("sumo-segmented");
    lang_row.set_halign(gtk4::Align::Start);

    let mut lang_head: Option<gtk4::ToggleButton> = None;
    for (loc, label) in [(AppLocale::ZhCn, "简体中文"), (AppLocale::EnUs, "English")] {
        let btn = gtk4::ToggleButton::with_label(label);
        btn.add_css_class("sumo-seg-btn");
        if let Some(ref h) = lang_head {
            btn.set_group(Some(h));
        } else {
            lang_head = Some(btn.clone());
        }
        btn.set_active(cfg.locale == loc);
        let inner_weak = Rc::downgrade(inner);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing.get() && inner_ref.state.config().locale != loc {
                    inner_ref.state.set_locale(loc);
                }
            }
        });
        lang_row.append(&btn);
    }
    lang_group.append(&lang_row);
    inner.content_box.append(&lang_group);

    // 2. Appearance, Accent & Card Scale Group
    let app_group = build_pref_group(sumo_core::t("settings.appearanceTitle", locale), None);

    // Light / Dark Mode row
    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let mode_lbl = gtk4::Label::new(Some(tr(locale, "明暗外观", "Color Scheme")));
    mode_lbl.set_xalign(0.0);
    mode_lbl.set_hexpand(true);
    mode_row.append(&mode_lbl);

    let theme_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    theme_seg.add_css_class("sumo-segmented");
    let mut theme_head: Option<gtk4::ToggleButton> = None;
    for (tm, zh, en) in [
        (ThemeMode::Light, "浅色", "Light"),
        (ThemeMode::Dark, "深色", "Dark"),
    ] {
        let btn = gtk4::ToggleButton::with_label(tr(locale, zh, en));
        btn.add_css_class("sumo-seg-btn");
        if let Some(ref h) = theme_head {
            btn.set_group(Some(h));
        } else {
            theme_head = Some(btn.clone());
        }
        btn.set_active(cfg.theme_mode == tm);
        let inner_weak = Rc::downgrade(inner);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing.get() && inner_ref.state.config().theme_mode != tm {
                    inner_ref.state.set_theme_mode(tm);
                }
            }
        });
        theme_seg.append(&btn);
    }
    mode_row.append(&theme_seg);
    app_group.append(&mode_row);

    // 5 Accent Theme swatches
    let accent_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let accent_lbl = gtk4::Label::new(Some(sumo_core::t("settings.accentColor", locale)));
    accent_lbl.set_xalign(0.0);
    accent_lbl.set_hexpand(true);
    accent_row.append(&accent_lbl);

    let accent_flow = gtk4::FlowBox::new();
    accent_flow.set_selection_mode(gtk4::SelectionMode::None);
    accent_flow.set_homogeneous(false);
    accent_flow.set_min_children_per_line(3);
    accent_flow.set_max_children_per_line(5);
    accent_flow.set_column_spacing(6);
    accent_flow.set_row_spacing(6);

    let mut accent_head: Option<gtk4::ToggleButton> = None;
    for accent in AccentTheme::ALL {
        let btn = gtk4::ToggleButton::new();
        btn.add_css_class("sumo-btn-ghost");
        if cfg.accent_theme == accent {
            btn.add_css_class("sumo-pill-accent");
        }

        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        hbox.append(&build_accent_swatch(accent, cfg.theme_mode.is_dark()));
        hbox.append(&gtk4::Label::new(Some(accent.label(locale))));
        btn.set_child(Some(&hbox));

        if let Some(ref h) = accent_head {
            btn.set_group(Some(h));
        } else {
            accent_head = Some(btn.clone());
        }
        btn.set_active(cfg.accent_theme == accent);
        let inner_weak = Rc::downgrade(inner);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing.get() && inner_ref.state.config().accent_theme != accent {
                    inner_ref.state.set_accent_theme(accent);
                }
            }
        });
        accent_flow.insert(&btn, -1);
    }
    accent_row.append(&accent_flow);
    app_group.append(&accent_row);

    // Card Scale row
    let scale_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let scale_lbl = gtk4::Label::new(Some(tr(locale, "公式卡片尺寸", "Case Card Size")));
    scale_lbl.set_xalign(0.0);
    scale_lbl.set_hexpand(true);
    scale_row.append(&scale_lbl);

    let scale_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    scale_seg.add_css_class("sumo-segmented");
    let mut scale_head: Option<gtk4::ToggleButton> = None;
    for (scale, zh, en) in [
        (CaseCardScale::Compact, "紧凑", "Compact"),
        (CaseCardScale::Comfortable, "适中", "Comfortable"),
        (CaseCardScale::Large, "大图", "Large"),
    ] {
        let btn = gtk4::ToggleButton::with_label(tr(locale, zh, en));
        btn.add_css_class("sumo-seg-btn");
        if let Some(ref h) = scale_head {
            btn.set_group(Some(h));
        } else {
            scale_head = Some(btn.clone());
        }
        btn.set_active(cfg.case_card_scale == scale);
        let inner_weak = Rc::downgrade(inner);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(inner_ref) = inner_weak.upgrade() {
                if inner_ref.syncing.get() {
                    return;
                }
                {
                    let mut guard = inner_ref.state.borrow_mut();
                    if guard.config.case_card_scale == scale {
                        return;
                    }
                    guard.config.case_card_scale = scale;
                }
                inner_ref.state.save_config();
                inner_ref.state.notify(StateEvent::ConfigChanged);
            }
        });
        scale_seg.append(&btn);
    }
    scale_row.append(&scale_seg);
    app_group.append(&scale_row);

    // Reduce Transparency / High-Contrast Fallback row
    let glass_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let glass_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    glass_text_col.set_hexpand(true);

    let glass_title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let glass_lbl = gtk4::Label::new(Some(tr(
        locale,
        "减少透明度（高对比降级）",
        "Reduce Transparency",
    )));
    glass_lbl.set_xalign(0.0);
    glass_title_row.append(&glass_lbl);

    let blur_active = crate::theme::supports_native_backdrop_filter() && !cfg.reduce_transparency;
    let status_pill = gtk4::Label::new(Some(if blur_active {
        tr(locale, "GTK 4.22 实时玻璃", "Live Glass Blur")
    } else {
        tr(locale, "高对比表面", "High Contrast")
    }));
    status_pill.add_css_class("sumo-pill");
    if blur_active {
        status_pill.add_css_class("sumo-badge-success");
    }
    glass_title_row.append(&status_pill);
    glass_text_col.append(&glass_title_row);

    let glass_hint = gtk4::Label::new(Some(tr(
        locale,
        "关闭顶栏与侧边栏实时背景模糊并提高面板不透明度；系统减弱动态效果会自动同步至导航弹簧。",
        "Disables live backdrop blur on floating bars and raises panel opacity; system Reduced Motion automatically applies to navigation springs.",
    )));
    glass_hint.add_css_class("caption");
    glass_hint.add_css_class("sumo-muted");
    glass_hint.set_xalign(0.0);
    glass_hint.set_wrap(true);
    glass_text_col.append(&glass_hint);
    glass_row.append(&glass_text_col);

    let reduce_sw = gtk4::Switch::new();
    reduce_sw.set_valign(gtk4::Align::Center);
    reduce_sw.set_active(cfg.reduce_transparency);
    {
        let inner_weak = Rc::downgrade(inner);
        reduce_sw.connect_state_set(move |_, enabled| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                if !inner_ref.syncing.get() {
                    inner_ref.state.set_reduce_transparency(enabled);
                }
            }
            glib::Propagation::Proceed
        });
    }
    *inner.reduce_transparency_switch.borrow_mut() = Some(reduce_sw.clone());
    glass_row.append(&reduce_sw);
    app_group.append(&glass_row);

    inner.content_box.append(&app_group);

    // 3. Backup & Data Migration Group
    let backup_group = build_pref_group(
        sumo_core::t("settings.backupTitle", locale),
        Some(tr(
            locale,
            "支持标准 ExportPayloadV1 及 CubeBase 兼容 JSON 备份，覆盖导入或恢复前会自动创建安全快照。",
            "Supports ExportPayloadV1 and legacy CubeBase JSON backups. A safety snapshot is created before every import or restore.",
        )),
    );

    let actions_flow = gtk4::FlowBox::new();
    actions_flow.set_selection_mode(gtk4::SelectionMode::None);
    actions_flow.set_homogeneous(false);
    actions_flow.set_min_children_per_line(2);
    actions_flow.set_max_children_per_line(4);
    actions_flow.set_column_spacing(8);
    actions_flow.set_row_spacing(8);

    let export_btn = gtk4::Button::with_label(sumo_core::t("settings.exportJson", locale));
    export_btn.add_css_class("sumo-btn-primary");
    {
        let inner_weak = Rc::downgrade(inner);
        export_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_export_json(&inner_ref);
            }
        });
    }
    actions_flow.insert(&export_btn, -1);

    let import_btn = gtk4::Button::with_label(sumo_core::t("settings.importJson", locale));
    import_btn.add_css_class("sumo-btn-ghost");
    {
        let inner_weak = Rc::downgrade(inner);
        import_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_import_json(&inner_ref);
            }
        });
    }
    actions_flow.insert(&import_btn, -1);

    let snapshot_btn = gtk4::Button::with_label(sumo_core::t("settings.createSnapshot", locale));
    snapshot_btn.add_css_class("sumo-btn-ghost");
    {
        let inner_weak = Rc::downgrade(inner);
        snapshot_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                present_create_snapshot_dialog(&inner_ref);
            }
        });
    }
    actions_flow.insert(&snapshot_btn, -1);

    let restore_presets_btn =
        gtk4::Button::with_label(sumo_core::t("settings.restorePresets", locale));
    restore_presets_btn.add_css_class("sumo-btn-ghost");
    {
        let inner_weak = Rc::downgrade(inner);
        restore_presets_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_restore_presets(&inner_ref);
            }
        });
    }
    actions_flow.insert(&restore_presets_btn, -1);

    backup_group.append(&actions_flow);
    inner.content_box.append(&backup_group);

    // 4. AI Solve Coach Configuration Group
    let (ai_group, ai_handle) = build_ai_coach_group(inner, &cfg.ai, locale);
    *inner.ai_controls.borrow_mut() = Some(ai_handle);
    inner.content_box.append(&ai_group);

    // 5. Sound & Lightweight Assistant Group
    let (assist_group, sound_sw, mascot_sw) = build_sound_and_mascot_group(inner, &cfg, locale);
    *inner.sound_switch.borrow_mut() = Some(sound_sw);
    *inner.mascot_switch.borrow_mut() = Some(mascot_sw);
    inner.content_box.append(&assist_group);

    // 6. Local Snapshots List
    let snap_group = build_pref_group(sumo_core::t("settings.snapshots", locale), None);
    if backups.is_empty() {
        let empty = gtk4::Label::new(Some(sumo_core::t("settings.noSnapshots", locale)));
        empty.add_css_class("sumo-muted");
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        snap_group.append(&empty);
    } else {
        for backup in backups {
            snap_group.append(&build_snapshot_row(inner, &backup, locale));
        }
    }
    inner.content_box.append(&snap_group);

    inner.syncing.set(false);
    refresh_secret_status(inner);
}

fn sync_dynamic_toggles(inner: &Rc<SettingsInner>, cfg: &crate::config::AppConfig) {
    if inner.syncing.get() {
        return;
    }
    inner.syncing.set(true);
    if let Some(sw) = inner.sound_switch.borrow().as_ref() {
        if sw.is_active() != cfg.sound_enabled {
            sw.set_active(cfg.sound_enabled);
        }
    }
    if let Some(sw) = inner.mascot_switch.borrow().as_ref() {
        if sw.is_active() != cfg.mascot_enabled {
            sw.set_active(cfg.mascot_enabled);
        }
    }
    if let Some(sw) = inner.reduce_transparency_switch.borrow().as_ref() {
        if sw.is_active() != cfg.reduce_transparency {
            sw.set_active(cfg.reduce_transparency);
        }
    }
    if let Some(ai) = inner.ai_controls.borrow().as_ref() {
        if ai.enable_switch.is_active() != cfg.ai.enabled {
            ai.enable_switch.set_active(cfg.ai.enabled);
        }
        if ai.insecure_fallback_switch.is_active() != cfg.ai.allow_insecure_key_fallback {
            ai.insecure_fallback_switch
                .set_active(cfg.ai.allow_insecure_key_fallback);
        }
    }
    inner.syncing.set(false);
}

fn build_pref_group(title: &str, subtitle: Option<&str>) -> gtk4::Box {
    let group = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    group.add_css_class("sumo-pref-group");

    let hdr = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let t_lbl = gtk4::Label::new(Some(title));
    t_lbl.add_css_class("title-4");
    t_lbl.set_xalign(0.0);
    hdr.append(&t_lbl);

    if let Some(sub) = subtitle {
        let s_lbl = gtk4::Label::new(Some(sub));
        s_lbl.add_css_class("sumo-secondary");
        s_lbl.set_xalign(0.0);
        s_lbl.set_wrap(true);
        hdr.append(&s_lbl);
    }

    group.append(&hdr);
    group
}

fn build_snapshot_row(
    inner: &Rc<SettingsInner>,
    backup: &BackupRecord,
    locale: AppLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("sumo-card");

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    info_col.set_hexpand(true);

    let title = gtk4::Label::new(Some(&backup.name));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let size_kb = backup.data_json.len().div_ceil(1024);
    let meta_text = if backup.note.trim().is_empty() {
        format!("{} · {} KB", backup.created_at, size_kb)
    } else {
        format!("{} · {} · {} KB", backup.created_at, backup.note, size_kb)
    };
    let meta = gtk4::Label::new(Some(&meta_text));
    meta.add_css_class("sumo-muted");
    meta.add_css_class("caption");
    meta.set_xalign(0.0);
    meta.set_wrap(true);

    info_col.append(&title);
    info_col.append(&meta);
    row.append(&info_col);

    let restore_btn = gtk4::Button::with_label(tr(locale, "恢复", "Restore"));
    restore_btn.add_css_class("sumo-btn-ghost");
    restore_btn.set_valign(gtk4::Align::Center);
    {
        let inner_weak = Rc::downgrade(inner);
        let snap_name = backup.name.clone();
        let snap_json = backup.data_json.clone();
        restore_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let Some(win) = inner_ref.window_weak.upgrade() else {
                return;
            };
            let heading = tr(locale, "恢复本地快照", "Restore Snapshot");
            let body = if locale == AppLocale::EnUs {
                format!(
                    "Restore snapshot \"{snap_name}\"? A safety snapshot of your current library will be saved automatically first."
                )
            } else {
                format!(
                    "确定恢复快照「{snap_name}」吗？（系统会先自动备份当前状态，再原子恢复全部公式库数据）"
                )
            };
            let inner_confirm = Rc::downgrade(&inner_ref);
            let snap_json_clone = snap_json.clone();
            present_destructive_confirm(
                &win,
                heading,
                &body,
                sumo_core::t("common.cancel", locale),
                tr(locale, "确认恢复", "Restore"),
                move || {
                    let Some(r) = inner_confirm.upgrade() else {
                        return;
                    };
                    let res = {
                        let mut guard = r.state.borrow_mut();
                        let res = guard
                            .storage
                            .import_data_json_with_snapshot(&snap_json_clone);
                        if res.is_ok() {
                            guard.selected_module_id = None;
                            guard.selected_set_id = None;
                            guard.selected_state_id = None;
                            guard.sync_selection_defaults();
                        }
                        res
                    };
                    match res {
                        Ok(report) => {
                            r.state.notify(StateEvent::LibraryMutated);
                            r.state.notify(StateEvent::SelectionChanged);
                            (r.on_refresh)();
                            let msg = if locale == AppLocale::EnUs {
                                format!("Snapshot restored ({} cases)", report.imported_states)
                            } else {
                                format!("快照已恢复（共 {} 个状态）", report.imported_states)
                            };
                            show_toast(&r.toast_weak, &msg);
                        }
                        Err(err) => show_toast(&r.toast_weak, &err.to_string()),
                    }
                },
            );
        });
    }
    row.append(&restore_btn);

    if let Some(backup_id) = backup.id {
        let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        del_btn.add_css_class("flat");
        del_btn.set_valign(gtk4::Align::Center);
        del_btn.set_tooltip_text(Some(sumo_core::t("common.delete", locale)));
        let inner_weak = Rc::downgrade(inner);
        let snap_name = backup.name.clone();
        del_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let Some(win) = inner_ref.window_weak.upgrade() else {
                return;
            };
            let heading = tr(locale, "删除本地快照", "Delete Snapshot");
            let body = if locale == AppLocale::EnUs {
                format!("Delete snapshot \"{snap_name}\"?")
            } else {
                format!("确定删除本地快照「{snap_name}」吗？")
            };
            let inner_confirm = Rc::downgrade(&inner_ref);
            present_destructive_confirm(
                &win,
                heading,
                &body,
                sumo_core::t("common.cancel", locale),
                sumo_core::t("common.delete", locale),
                move || {
                    let Some(r) = inner_confirm.upgrade() else {
                        return;
                    };
                    let res = {
                        let mut guard = r.state.borrow_mut();
                        guard.storage.delete_backup(backup_id)
                    };
                    match res {
                        Ok(()) => {
                            r.state.notify(StateEvent::LibraryMutated);
                            show_toast(&r.toast_weak, tr(locale, "已删除快照", "Snapshot deleted"));
                        }
                        Err(err) => show_toast(&r.toast_weak, &err.to_string()),
                    }
                },
            );
        });
        row.append(&del_btn);
    }

    row
}

fn build_json_file_filters(locale: AppLocale) -> gio::ListStore {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some(tr(
        locale,
        "JSON 备份文件 (*.json)",
        "JSON Backup (*.json)",
    )));
    filter.add_pattern("*.json");
    filter.add_mime_type("application/json");
    let store = gio::ListStore::new::<gtk4::FileFilter>();
    store.append(&filter);
    store
}

fn handle_export_json(inner: &Rc<SettingsInner>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let locale = inner.state.config().locale;
    let json_res = inner.state.borrow().storage.export_all_data_json();
    let json_text = match json_res {
        Ok(data) => data,
        Err(err) => {
            show_toast(&inner.toast_weak, &err.to_string());
            return;
        }
    };

    let dialog = gtk4::FileDialog::builder()
        .title(sumo_core::t("settings.exportJson", locale))
        .modal(true)
        .initial_name(format!(
            "sumo-backup-{}.json",
            Utc::now().format("%Y-%m-%d")
        ))
        .filters(&build_json_file_filters(locale))
        .build();

    let toast_weak = inner.toast_weak.clone();
    let payload_cell = Rc::new(RefCell::new(Some(json_text)));
    dialog.save(Some(&win), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(body) = payload_cell.borrow_mut().take() else {
            return;
        };

        let write_res = if let Some(path) = file.path() {
            std::fs::write(path, body.as_bytes()).map_err(|e| e.to_string())
        } else {
            file.replace_contents(
                body.as_bytes(),
                None,
                false,
                gio::FileCreateFlags::REPLACE_DESTINATION,
                gio::Cancellable::NONE,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        };

        match write_res {
            Ok(()) => show_toast(
                &toast_weak,
                tr(locale, "JSON 备份已导出", "JSON backup exported"),
            ),
            Err(err) => show_toast(&toast_weak, &err),
        }
    });
}

fn handle_import_json(inner: &Rc<SettingsInner>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let locale = inner.state.config().locale;
    let dialog = gtk4::FileDialog::builder()
        .title(sumo_core::t("settings.importJson", locale))
        .modal(true)
        .filters(&build_json_file_filters(locale))
        .build();

    let inner_weak = Rc::downgrade(inner);
    dialog.open(Some(&win), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };

        let read_res: Result<String, String> = if let Some(path) = file.path() {
            std::fs::read_to_string(path).map_err(|e| e.to_string())
        } else {
            file.load_contents(gio::Cancellable::NONE)
                .map_err(|e| e.to_string())
                .and_then(|(bytes, _)| String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string()))
        };

        let raw_json = match read_res {
            Ok(s) => s,
            Err(err) => {
                show_toast(&inner_ref.toast_weak, &err);
                return;
            }
        };

        let import_res = {
            let mut guard = inner_ref.state.borrow_mut();
            let res = guard.storage.import_data_json_with_snapshot(&raw_json);
            if res.is_ok() {
                guard.selected_module_id = None;
                guard.selected_set_id = None;
                guard.selected_state_id = None;
                guard.sync_selection_defaults();
            }
            res
        };

        match import_res {
            Ok(report) => {
                inner_ref.state.notify(StateEvent::LibraryMutated);
                inner_ref.state.notify(StateEvent::SelectionChanged);
                (inner_ref.on_refresh)();
                let msg = if locale == AppLocale::EnUs {
                    format!(
                        "Imported {} cases (safety snapshot #{} created)",
                        report.imported_states, report.snapshot_id
                    )
                } else {
                    format!(
                        "成功导入 {} 个状态（已自动创建安全快照 #{}）",
                        report.imported_states, report.snapshot_id
                    )
                };
                show_toast(&inner_ref.toast_weak, &msg);
            }
            Err(err) => show_toast(&inner_ref.toast_weak, &err.to_string()),
        }
    });
}

fn handle_restore_presets(inner: &Rc<SettingsInner>) {
    let locale = inner.state.config().locale;
    let mut total_added_states = 0usize;
    let mut error_msg: Option<String> = None;

    {
        let mut guard = inner.state.borrow_mut();
        for mode in CubeMode::ALL {
            let _ = guard
                .storage
                .set_setting(&format!("preset_version_{}", mode.as_str()), "");
            match guard.storage.seed_mode(mode) {
                Ok(report) => {
                    total_added_states += report.added_states;
                }
                Err(err) => {
                    error_msg = Some(err.to_string());
                    break;
                }
            }
        }
        if total_added_states > 0 {
            guard.sync_selection_defaults();
        }
    }

    if let Some(err) = error_msg {
        show_toast(&inner.toast_weak, &err);
        return;
    }

    if total_added_states > 0 {
        inner.state.notify(StateEvent::LibraryMutated);
        inner.state.notify(StateEvent::SelectionChanged);
        (inner.on_refresh)();
        let msg = if locale == AppLocale::EnUs {
            format!("Restored {total_added_states} missing official cases")
        } else {
            format!("已补充 {total_added_states} 个缺失的官方预设状态")
        };
        show_toast(&inner.toast_weak, &msg);
    } else {
        show_toast(
            &inner.toast_weak,
            tr(
                locale,
                "官方预设已全部完整",
                "All official presets are already present",
            ),
        );
    }
}

fn present_create_snapshot_dialog(inner: &Rc<SettingsInner>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let locale = inner.state.config().locale;

    let dialog = adw::Dialog::new();
    dialog.set_title(sumo_core::t("settings.createSnapshot", locale));
    dialog.set_content_width(400);

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);

    let cancel_btn = gtk4::Button::with_label(sumo_core::t("common.cancel", locale));
    cancel_btn.add_css_class("sumo-btn-ghost");
    {
        let dw = dialog.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dw.upgrade() {
                d.close();
            }
        });
    }
    header.pack_start(&cancel_btn);

    let save_btn = gtk4::Button::with_label(sumo_core::t("common.save", locale));
    save_btn.add_css_class("sumo-btn-primary");
    header.pack_end(&save_btn);
    toolbar.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_margin_top(14);
    body.set_margin_bottom(16);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let default_name = if locale == AppLocale::EnUs {
        format!(
            "Manual Snapshot {}",
            Utc::now().format("%Y-%m-%d %H:%M UTC")
        )
    } else {
        format!("手动快照 {}", Utc::now().format("%Y-%m-%d %H:%M UTC"))
    };
    let name_entry = gtk4::Entry::new();
    name_entry.set_text(&default_name);

    let note_entry = gtk4::Entry::new();
    note_entry.set_placeholder_text(Some(tr(locale, "备注（可选）", "Note (optional)")));

    body.append(&name_entry);
    body.append(&note_entry);
    toolbar.set_content(Some(&body));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    {
        let inner_weak = Rc::downgrade(inner);
        let dw = dialog.downgrade();
        let name_w = name_entry.downgrade();
        let note_w = note_entry.downgrade();
        save_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let name = name_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            if name.trim().is_empty() {
                show_toast(
                    &dialog_toast_weak,
                    tr(locale, "快照名称不能为空", "Snapshot name cannot be empty"),
                );
                return;
            }
            let note = note_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let res = {
                let mut guard = inner_ref.state.borrow_mut();
                guard.storage.create_local_snapshot(&name, &note)
            };
            match res {
                Ok(_) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                    show_toast(
                        &inner_ref.toast_weak,
                        tr(locale, "本地快照已创建", "Local snapshot created"),
                    );
                    if let Some(d) = dw.upgrade() {
                        d.close();
                    }
                }
                Err(err) => show_toast(&dialog_toast_weak, &err.to_string()),
            }
        });
    }

    dialog.present(Some(&win));
}

fn build_accent_swatch(accent: AccentTheme, is_dark: bool) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(14);
    area.set_content_height(14);
    area.set_valign(gtk4::Align::Center);
    let (r, g, b) = match (accent, is_dark) {
        (AccentTheme::Mono, false) => (0.07, 0.07, 0.07),
        (AccentTheme::Mono, true) => (0.96, 0.96, 0.97),
        (AccentTheme::Cobalt, false) => (0.0, 0.48, 1.0),
        (AccentTheme::Cobalt, true) => (0.04, 0.52, 1.0),
        (AccentTheme::Teal, false) => (0.05, 0.58, 0.53),
        (AccentTheme::Teal, true) => (0.08, 0.72, 0.65),
        (AccentTheme::Indigo, false) => (0.35, 0.34, 0.84),
        (AccentTheme::Indigo, true) => (0.48, 0.47, 0.94),
        (AccentTheme::Amber, false) => (0.85, 0.47, 0.02),
        (AccentTheme::Amber, true) => (0.96, 0.62, 0.04),
    };
    area.set_draw_func(move |_, cr, width, height| {
        let cx = f64::from(width) * 0.5;
        let cy = f64::from(height) * 0.5;
        let radius = cx.min(cy) - 1.0;
        if radius > 0.0 {
            cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
            cr.set_source_rgb(r, g, b);
            let _ = cr.fill();
        }
    });
    area
}

fn build_ai_coach_group(
    inner: &Rc<SettingsInner>,
    ai_cfg: &AiSettingsConfig,
    locale: AppLocale,
) -> (gtk4::Box, Rc<AiControlsHandle>) {
    let group = build_pref_group(
        tr(locale, "AI 复盘教练配置", "AI Solve Coach Configuration"),
        Some(tr(
            locale,
            "配置外部大模型流式点评（OpenAI 兼容 / Anthropic / 本地 Ollama）。API Key 仅通过系统 Secret Service 安全保存，绝不写入 config.toml。",
            "Configure external LLM streaming coaching (OpenAI-compat / Anthropic / local Ollama). API Keys are stored strictly in Secret Service and never written to config.toml.",
        )),
    );

    // 1. Enable switch
    let enable_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let enable_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    enable_col.set_hexpand(true);
    let enable_lbl = gtk4::Label::new(Some(tr(
        locale,
        "启用外部大模型深度复盘",
        "Enable External LLM Coaching",
    )));
    enable_lbl.set_xalign(0.0);
    let enable_hint = gtk4::Label::new(Some(tr(
        locale,
        "关闭时仍可 0ms 查看本地 L1–L3 确定性分析报告",
        "Deterministic 0ms local L1–L3 report always works even when disabled",
    )));
    enable_hint.add_css_class("caption");
    enable_hint.add_css_class("sumo-muted");
    enable_hint.set_xalign(0.0);
    enable_hint.set_wrap(true);
    enable_col.append(&enable_lbl);
    enable_col.append(&enable_hint);
    enable_row.append(&enable_col);

    let enable_switch = gtk4::Switch::new();
    enable_switch.set_valign(gtk4::Align::Center);
    enable_switch.set_active(ai_cfg.enabled);
    {
        let inner_weak = Rc::downgrade(inner);
        enable_switch.connect_active_notify(move |sw| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing.get() {
                return;
            }
            let mut next_ai = inner_ref.state.config().ai;
            next_ai.enabled = sw.is_active();
            inner_ref.state.set_ai_config(next_ai);
        });
    }
    enable_row.append(&enable_switch);
    group.append(&enable_row);

    // 2. Provider Presets
    let preset_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let preset_lbl = gtk4::Label::new(Some(tr(locale, "快速预设", "Provider Preset")));
    preset_lbl.set_xalign(0.0);
    preset_lbl.set_hexpand(true);
    preset_row.append(&preset_lbl);

    let preset_flow = gtk4::FlowBox::new();
    preset_flow.set_selection_mode(gtk4::SelectionMode::None);
    preset_flow.set_min_children_per_line(2);
    preset_flow.set_max_children_per_line(4);
    preset_flow.set_column_spacing(6);
    preset_flow.set_row_spacing(6);

    let mut preset_buttons = Vec::with_capacity(AI_PROVIDER_PRESETS.len());
    for preset in AI_PROVIDER_PRESETS {
        let label = match locale {
            AppLocale::ZhCn => preset.label_zh,
            AppLocale::EnUs => preset.label_en,
        };
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("sumo-btn-ghost");
        btn.add_css_class("sumo-mini-btn");
        if ai_cfg.preset_id == preset.id {
            btn.add_css_class("sumo-pill-accent");
        }
        preset_flow.insert(&btn, -1);
        preset_buttons.push((preset.id, btn));
    }
    preset_row.append(&preset_flow);
    group.append(&preset_row);

    // 3. Protocol selector
    let proto_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let proto_lbl = gtk4::Label::new(Some(tr(locale, "接口协议", "API Protocol")));
    proto_lbl.set_xalign(0.0);
    proto_lbl.set_hexpand(true);
    proto_row.append(&proto_lbl);

    let proto_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    proto_seg.add_css_class("sumo-segmented");
    let mut proto_head: Option<gtk4::ToggleButton> = None;
    let mut protocol_buttons = Vec::with_capacity(3);
    for (proto, zh, en) in [
        (AiApiProtocol::OpenaiCompat, "OpenAI 兼容", "OpenAI-Compat"),
        (AiApiProtocol::Anthropic, "Anthropic", "Anthropic"),
        (AiApiProtocol::Ollama, "Ollama", "Ollama"),
    ] {
        let btn = gtk4::ToggleButton::with_label(tr(locale, zh, en));
        btn.add_css_class("sumo-seg-btn");
        if let Some(ref h) = proto_head {
            btn.set_group(Some(h));
        } else {
            proto_head = Some(btn.clone());
        }
        btn.set_active(ai_cfg.protocol == proto);
        proto_seg.append(&btn);
        protocol_buttons.push((proto, btn));
    }
    proto_row.append(&proto_seg);
    group.append(&proto_row);

    // 4. Base URL + live validation feedback
    let url_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let url_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let url_lbl = gtk4::Label::new(Some("Base URL"));
    url_lbl.set_xalign(0.0);
    url_lbl.set_width_chars(14);
    url_row.append(&url_lbl);

    let base_url_entry = gtk4::Entry::new();
    base_url_entry.set_hexpand(true);
    base_url_entry.set_text(&ai_cfg.base_url);
    base_url_entry.set_placeholder_text(Some("https://api.deepseek.com/v1"));
    url_row.append(&base_url_entry);
    url_col.append(&url_row);

    let url_feedback_lbl = gtk4::Label::new(None);
    url_feedback_lbl.add_css_class("caption");
    url_feedback_lbl.set_xalign(0.0);
    url_feedback_lbl.set_wrap(true);
    update_url_validation_feedback(&base_url_entry, &url_feedback_lbl, locale);
    url_col.append(&url_feedback_lbl);
    group.append(&url_col);

    // 5. Model entry + Fetch Models Popover
    let model_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let model_lbl = gtk4::Label::new(Some(tr(locale, "模型名称", "Model ID")));
    model_lbl.set_xalign(0.0);
    model_lbl.set_width_chars(14);
    model_row.append(&model_lbl);

    let model_entry = gtk4::Entry::new();
    model_entry.set_hexpand(true);
    model_entry.set_text(&ai_cfg.model);
    model_entry.set_placeholder_text(Some("deepseek-chat"));
    model_row.append(&model_entry);

    let fetch_models_btn = gtk4::Button::with_label(tr(locale, "拉取模型", "Fetch Models"));
    fetch_models_btn.add_css_class("sumo-btn-ghost");
    model_row.append(&fetch_models_btn);

    let models_popover = gtk4::Popover::new();
    models_popover.set_parent(&fetch_models_btn);
    models_popover.set_position(gtk4::PositionType::Bottom);

    let models_scroll = gtk4::ScrolledWindow::new();
    models_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    models_scroll.set_size_request(280, 240);

    let models_list = gtk4::ListBox::new();
    models_list.set_selection_mode(gtk4::SelectionMode::None);
    models_list.set_activate_on_single_click(true);
    models_list.add_css_class("boxed-list");
    models_scroll.set_child(Some(&models_list));
    models_popover.set_child(Some(&models_scroll));

    {
        let pop_destroy = models_popover.clone();
        fetch_models_btn.connect_destroy(move |_| {
            pop_destroy.unparent();
        });
    }

    group.append(&model_row);

    // 6. API Key + Secret Service status + explicit fallback switch
    let key_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    key_card.add_css_class("sumo-card");

    let key_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let key_title = gtk4::Label::new(Some(tr(
        locale,
        "API Key（系统密钥环隔离存储）",
        "API Key (Isolated Secret Service Storage)",
    )));
    key_title.add_css_class("heading");
    key_title.set_xalign(0.0);
    key_title.set_hexpand(true);
    key_hdr.append(&key_title);

    let secret_backend_badge = gtk4::Label::new(Some(tr(locale, "检测密钥环...", "Checking...")));
    secret_backend_badge.add_css_class("sumo-pill");
    key_hdr.append(&secret_backend_badge);
    key_card.append(&key_hdr);

    let key_entry_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let api_key_entry = gtk4::PasswordEntry::new();
    api_key_entry.set_hexpand(true);
    api_key_entry.set_show_peek_icon(true);
    api_key_entry.set_placeholder_text(Some(tr(
        locale,
        "输入新 API Key（绝不会写入 config.toml）",
        "Enter API Key (never written to config.toml)",
    )));
    key_entry_row.append(&api_key_entry);

    let save_key_btn = gtk4::Button::with_label(tr(locale, "保存密钥", "Save Key"));
    save_key_btn.add_css_class("sumo-btn-ghost");
    key_entry_row.append(&save_key_btn);

    let clear_key_btn = gtk4::Button::with_label(tr(locale, "清除密钥", "Clear Key"));
    clear_key_btn.add_css_class("sumo-btn-danger");
    key_entry_row.append(&clear_key_btn);
    key_card.append(&key_entry_row);

    let key_status_lbl = gtk4::Label::new(Some(tr(
        locale,
        "正在读取系统 Secret Service 状态...",
        "Checking Secret Service key status...",
    )));
    key_status_lbl.add_css_class("caption");
    key_status_lbl.add_css_class("sumo-secondary");
    key_status_lbl.set_xalign(0.0);
    key_status_lbl.set_wrap(true);
    key_card.append(&key_status_lbl);

    let fallback_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let fallback_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    fallback_col.set_hexpand(true);
    let fallback_lbl = gtk4::Label::new(Some(tr(
        locale,
        "允许降级保存至本地 0600 文件（仅在无系统密钥环时）",
        "Allow fallback to local 0600 file if Secret Service is unavailable",
    )));
    fallback_lbl.add_css_class("caption");
    fallback_lbl.set_xalign(0.0);
    fallback_lbl.set_wrap(true);
    let fallback_warn = gtk4::Label::new(Some(tr(
        locale,
        "默认关闭：无系统 Secret Service 时将拒绝写入本地文件以保护密钥安全。",
        "Off by default: refuses local plaintext storage when Secret Service is absent.",
    )));
    fallback_warn.add_css_class("caption");
    fallback_warn.add_css_class("sumo-muted");
    fallback_warn.set_xalign(0.0);
    fallback_warn.set_wrap(true);
    fallback_col.append(&fallback_lbl);
    fallback_col.append(&fallback_warn);
    fallback_row.append(&fallback_col);

    let insecure_fallback_switch = gtk4::Switch::new();
    insecure_fallback_switch.set_valign(gtk4::Align::Center);
    insecure_fallback_switch.set_active(ai_cfg.allow_insecure_key_fallback);
    fallback_row.append(&insecure_fallback_switch);
    key_card.append(&fallback_row);
    group.append(&key_card);

    // 7. Thinking depth selector
    let think_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let think_lbl = gtk4::Label::new(Some(tr(locale, "思考深度", "Thinking Depth")));
    think_lbl.set_xalign(0.0);
    think_lbl.set_hexpand(true);
    think_row.append(&think_lbl);

    let think_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    think_seg.add_css_class("sumo-segmented");
    let mut think_head: Option<gtk4::ToggleButton> = None;
    let mut thinking_buttons = Vec::with_capacity(4);
    for (depth, zh, en) in [
        (AiThinkingDepth::Off, "极速 (关)", "Off"),
        (AiThinkingDepth::Low, "轻度", "Low"),
        (AiThinkingDepth::Medium, "均衡", "Medium"),
        (AiThinkingDepth::High, "深度", "High"),
    ] {
        let btn = gtk4::ToggleButton::with_label(tr(locale, zh, en));
        btn.add_css_class("sumo-seg-btn");
        if let Some(ref h) = think_head {
            btn.set_group(Some(h));
        } else {
            think_head = Some(btn.clone());
        }
        btn.set_active(ai_cfg.thinking_depth == depth);
        think_seg.append(&btn);
        thinking_buttons.push((depth, btn));
    }
    think_row.append(&think_seg);
    group.append(&think_row);

    // 8. Pause threshold mode (Auto / Manual + ms)
    let pause_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let pause_lbl = gtk4::Label::new(Some(tr(locale, "L1 停顿判定阈值", "L1 Pause Threshold")));
    pause_lbl.set_xalign(0.0);
    pause_lbl.set_hexpand(true);
    pause_row.append(&pause_lbl);

    let pause_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pause_seg.add_css_class("sumo-segmented");
    let pause_auto_btn = gtk4::ToggleButton::with_label(tr(locale, "自动", "Auto"));
    pause_auto_btn.add_css_class("sumo-seg-btn");
    let pause_manual_btn = gtk4::ToggleButton::with_label(tr(locale, "手动", "Manual"));
    pause_manual_btn.add_css_class("sumo-seg-btn");
    pause_manual_btn.set_group(Some(&pause_auto_btn));
    pause_auto_btn.set_active(ai_cfg.pause_threshold_mode == PauseThresholdMode::Auto);
    pause_manual_btn.set_active(ai_cfg.pause_threshold_mode == PauseThresholdMode::Manual);
    pause_seg.append(&pause_auto_btn);
    pause_seg.append(&pause_manual_btn);
    pause_row.append(&pause_seg);

    let pause_adj = gtk4::Adjustment::new(
        ai_cfg.custom_pause_threshold_ms.clamp(200, 1200) as f64,
        200.0,
        1200.0,
        50.0,
        100.0,
        0.0,
    );
    let pause_ms_spin = gtk4::SpinButton::new(Some(&pause_adj), 50.0, 0);
    pause_ms_spin.set_sensitive(ai_cfg.pause_threshold_mode == PauseThresholdMode::Manual);
    pause_row.append(&pause_ms_spin);

    let ms_unit_lbl = gtk4::Label::new(Some("ms"));
    ms_unit_lbl.add_css_class("sumo-muted");
    pause_row.append(&ms_unit_lbl);
    group.append(&pause_row);

    // 9. Action row: Save AI Config + Test Connection + status
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let save_ai_btn = gtk4::Button::with_label(tr(locale, "保存 AI 配置", "Save AI Config"));
    save_ai_btn.add_css_class("sumo-btn-primary");
    action_row.append(&save_ai_btn);

    let test_conn_btn = gtk4::Button::with_label(tr(locale, "测试连接", "Test Connection"));
    test_conn_btn.add_css_class("sumo-btn-ghost");
    action_row.append(&test_conn_btn);

    let action_status_lbl = gtk4::Label::new(None);
    action_status_lbl.add_css_class("caption");
    action_status_lbl.add_css_class("sumo-secondary");
    action_status_lbl.set_xalign(0.0);
    action_status_lbl.set_hexpand(true);
    action_status_lbl.set_wrap(true);
    action_row.append(&action_status_lbl);
    group.append(&action_row);

    let initial_preset_id = AI_PROVIDER_PRESETS
        .iter()
        .find(|p| p.id == ai_cfg.preset_id)
        .map_or("deepseek", |p| p.id);

    let handle = Rc::new(AiControlsHandle {
        preset_id: Cell::new(initial_preset_id),
        protocol: Cell::new(ai_cfg.protocol),
        thinking_depth: Cell::new(ai_cfg.thinking_depth),
        pause_mode: Cell::new(ai_cfg.pause_threshold_mode),
        enable_switch,
        preset_buttons: preset_buttons.clone(),
        protocol_buttons: protocol_buttons.clone(),
        base_url_entry: base_url_entry.clone(),
        url_feedback_lbl: url_feedback_lbl.clone(),
        model_entry: model_entry.clone(),
        fetch_models_btn: fetch_models_btn.clone(),
        models_popover: models_popover.clone(),
        models_list: models_list.clone(),
        api_key_entry,
        key_status_lbl,
        secret_backend_badge,
        insecure_fallback_switch: insecure_fallback_switch.clone(),
        pause_ms_spin: pause_ms_spin.clone(),
        test_conn_btn: test_conn_btn.clone(),
        action_status_lbl,
    });

    // Wire preset buttons
    for preset in AI_PROVIDER_PRESETS {
        if let Some((_, btn)) = preset_buttons.iter().find(|(id, _)| *id == preset.id) {
            let inner_weak = Rc::downgrade(inner);
            let h_weak = Rc::downgrade(&handle);
            let p = *preset;
            btn.connect_clicked(move |_| {
                let (Some(inner_ref), Some(h)) = (inner_weak.upgrade(), h_weak.upgrade()) else {
                    return;
                };
                h.preset_id.set(p.id);
                h.protocol.set(p.protocol);
                for (id, b) in &h.preset_buttons {
                    if *id == p.id {
                        b.add_css_class("sumo-pill-accent");
                    } else {
                        b.remove_css_class("sumo-pill-accent");
                    }
                }
                inner_ref.syncing.set(true);
                for (proto, tb) in &h.protocol_buttons {
                    tb.set_active(*proto == p.protocol);
                }
                inner_ref.syncing.set(false);
                h.base_url_entry.set_text(p.base_url);
                h.model_entry.set_text(p.default_model);
                update_url_validation_feedback(&h.base_url_entry, &h.url_feedback_lbl, locale);
                refresh_secret_status(&inner_ref);
            });
        }
    }

    // Wire protocol toggles
    for (proto, btn) in &protocol_buttons {
        let inner_weak = Rc::downgrade(inner);
        let h_weak = Rc::downgrade(&handle);
        let p = *proto;
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            let (Some(inner_ref), Some(h)) = (inner_weak.upgrade(), h_weak.upgrade()) else {
                return;
            };
            if inner_ref.syncing.get() {
                return;
            }
            h.protocol.set(p);
            refresh_secret_status(&inner_ref);
        });
    }

    // Live Base URL validation feedback
    {
        let fb_w = url_feedback_lbl.downgrade();
        base_url_entry.connect_changed(move |entry| {
            if let Some(lbl) = fb_w.upgrade() {
                update_url_validation_feedback(entry, &lbl, locale);
            }
        });
    }

    // Thinking depth toggles
    for (depth, btn) in &thinking_buttons {
        let inner_weak = Rc::downgrade(inner);
        let h_weak = Rc::downgrade(&handle);
        let d = *depth;
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            let (Some(inner_ref), Some(h)) = (inner_weak.upgrade(), h_weak.upgrade()) else {
                return;
            };
            if !inner_ref.syncing.get() {
                h.thinking_depth.set(d);
            }
        });
    }

    // Pause threshold mode toggles
    {
        let h_weak = Rc::downgrade(&handle);
        pause_auto_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(h) = h_weak.upgrade() {
                h.pause_mode.set(PauseThresholdMode::Auto);
                h.pause_ms_spin.set_sensitive(false);
            }
        });
    }
    {
        let h_weak = Rc::downgrade(&handle);
        pause_manual_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(h) = h_weak.upgrade() {
                h.pause_mode.set(PauseThresholdMode::Manual);
                h.pause_ms_spin.set_sensitive(true);
            }
        });
    }

    // Wire insecure fallback toggle (updates AppConfig & refreshes SecretStore status)
    {
        let inner_weak = Rc::downgrade(inner);
        insecure_fallback_switch.connect_active_notify(move |sw| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing.get() {
                return;
            }
            let mut next_ai = inner_ref.state.config().ai;
            next_ai.allow_insecure_key_fallback = sw.is_active();
            inner_ref.state.set_ai_config(next_ai);
            refresh_secret_status(&inner_ref);
        });
    }

    // Wire Save API Key & Clear API Key
    {
        let inner_weak = Rc::downgrade(inner);
        save_key_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_save_api_key(&inner_ref);
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        clear_key_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_clear_api_key(&inner_ref);
            }
        });
    }

    // Wire Fetch Models + Popover row selection
    {
        let inner_weak = Rc::downgrade(inner);
        fetch_models_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_fetch_models(&inner_ref);
            }
        });
    }
    {
        let h_weak = Rc::downgrade(&handle);
        models_list.connect_row_activated(move |_, row| {
            let Some(h) = h_weak.upgrade() else {
                return;
            };
            let model_id = row.widget_name().to_string();
            if !model_id.trim().is_empty() {
                h.model_entry.set_text(&model_id);
            }
            h.models_popover.popdown();
        });
    }

    // Wire Save AI Config & Test Connection
    {
        let inner_weak = Rc::downgrade(inner);
        save_ai_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_save_ai_config(&inner_ref);
            }
        });
    }
    {
        let inner_weak = Rc::downgrade(inner);
        test_conn_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                handle_test_ai_connection(&inner_ref);
            }
        });
    }

    (group, handle)
}

fn build_sound_and_mascot_group(
    inner: &Rc<SettingsInner>,
    cfg: &crate::config::AppConfig,
    locale: AppLocale,
) -> (gtk4::Box, gtk4::Switch, gtk4::Switch) {
    let group = build_pref_group(
        tr(locale, "声音与轻量助手", "Sound & Lightweight Assistant"),
        None,
    );

    // 1. Sound Enabled toggle
    let sound_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let sound_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    sound_col.set_hexpand(true);
    let sound_lbl = gtk4::Label::new(Some(tr(
        locale,
        "计时与魔方交互提示音",
        "Timer & Cube Interaction Sound Cues",
    )));
    sound_lbl.set_xalign(0.0);
    let sound_hint = gtk4::Label::new(Some(tr(
        locale,
        "按需合成短促 22050 Hz PCM 提示音（长按就绪、停表、破纪录 PB 欢呼），零后台常驻音频线程。",
        "Synthesizes crisp PCM cues on demand (timer ready, stop, PB fanfare) with zero background audio threads.",
    )));
    sound_hint.add_css_class("caption");
    sound_hint.add_css_class("sumo-muted");
    sound_hint.set_xalign(0.0);
    sound_hint.set_wrap(true);
    sound_col.append(&sound_lbl);
    sound_col.append(&sound_hint);
    sound_row.append(&sound_col);

    let sound_switch = gtk4::Switch::new();
    sound_switch.set_valign(gtk4::Align::Center);
    sound_switch.set_active(cfg.sound_enabled);
    {
        let inner_weak = Rc::downgrade(inner);
        sound_switch.connect_active_notify(move |sw| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing.get() {
                return;
            }
            let enabled = sw.is_active();
            inner_ref.state.set_sound_enabled(enabled);
            if enabled {
                play_sound_cue(SoundCue::TimerReady, true);
            }
        });
    }
    sound_row.append(&sound_switch);
    group.append(&sound_row);

    // 2. Mascot Enabled toggle (Default OFF, strict 0% idle CPU)
    let mascot_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let mascot_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    mascot_col.set_hexpand(true);
    let mascot_lbl = gtk4::Label::new(Some(tr(
        locale,
        "CubeNeko 悬浮快捷助手（默认关闭）",
        "CubeNeko Floating Launcher (Off by Default)",
    )));
    mascot_lbl.set_xalign(0.0);
    let mascot_hint = gtk4::Label::new(Some(tr(
        locale,
        "在窗口右下角显示静态快捷跳转按钮（计时器 / 智能魔方 / Ctrl+K 搜索）。严格 0% 空闲 CPU，无定时器轮询、无鼠标追眼。",
        "Shows a static quick-jump button in the bottom-right corner (Timer / Smart Cube / Ctrl+K). Strictly 0% idle CPU, no timers or eye tracking.",
    )));
    mascot_hint.add_css_class("caption");
    mascot_hint.add_css_class("sumo-muted");
    mascot_hint.set_xalign(0.0);
    mascot_hint.set_wrap(true);
    mascot_col.append(&mascot_lbl);
    mascot_col.append(&mascot_hint);
    mascot_row.append(&mascot_col);

    let mascot_switch = gtk4::Switch::new();
    mascot_switch.set_valign(gtk4::Align::Center);
    mascot_switch.set_active(cfg.mascot_enabled);
    {
        let inner_weak = Rc::downgrade(inner);
        mascot_switch.connect_active_notify(move |sw| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            if inner_ref.syncing.get() {
                return;
            }
            inner_ref.state.set_mascot_enabled(sw.is_active());
        });
    }
    mascot_row.append(&mascot_switch);
    group.append(&mascot_row);

    (group, sound_switch, mascot_switch)
}

fn update_url_validation_feedback(
    entry: &gtk4::Entry,
    feedback_lbl: &gtk4::Label,
    locale: AppLocale,
) {
    feedback_lbl.remove_css_class("sumo-validation-ok");
    feedback_lbl.remove_css_class("sumo-validation-err");
    match validate_ai_endpoint_url(&entry.text()) {
        Ok(norm) => {
            feedback_lbl.add_css_class("sumo-validation-ok");
            let msg = if locale == AppLocale::EnUs {
                format!("Valid endpoint: {norm}")
            } else {
                format!("接口地址有效：{norm}")
            };
            feedback_lbl.set_text(&msg);
        }
        Err(err) => {
            feedback_lbl.add_css_class("sumo-validation-err");
            feedback_lbl.set_text(&err.to_string());
        }
    }
}

fn set_badge_style(badge: &gtk4::Label, style_class: &str, text: &str) {
    badge.remove_css_class("sumo-badge-success");
    badge.remove_css_class("sumo-badge-warning");
    badge.remove_css_class("sumo-badge-danger");
    badge.add_css_class(style_class);
    badge.set_text(text);
}

fn refresh_secret_status(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let my_gen = inner.ui_gen.get();
    let cfg = inner.state.config();
    let locale = cfg.locale;
    let allow_insecure = cfg.ai.allow_insecure_key_fallback;
    let protocol = ai.protocol.get();
    let secret_path = inner
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");

    let (tx, rx) =
        async_channel::bounded::<Result<(Option<String>, SecretBackendKind), SecretError>>(1);
    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let res = store.load_api_key(allow_insecure).await;
        let _ = tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.ui_gen.get() != my_gen {
            return;
        }
        let Some(ai_ref) = inner_ref.ai_controls.borrow().clone() else {
            return;
        };
        apply_secret_status_to_ui(&ai_ref, res, protocol, allow_insecure, locale);
    });
}

fn apply_secret_status_to_ui(
    ai: &AiControlsHandle,
    res: Result<(Option<String>, SecretBackendKind), SecretError>,
    protocol: AiApiProtocol,
    allow_insecure: bool,
    locale: AppLocale,
) {
    ai.key_status_lbl.remove_css_class("sumo-validation-err");
    match res {
        Ok((Some(key), SecretBackendKind::FreedesktopKeyring)) => {
            let masked = mask_api_key(&key);
            set_badge_style(
                &ai.secret_backend_badge,
                "sumo-badge-success",
                tr(locale, "系统密钥环", "Secret Service"),
            );
            let msg = if locale == AppLocale::EnUs {
                format!("Stored key (Freedesktop Keyring): {masked}")
            } else {
                format!("已安全保存密钥（系统密钥环）：{masked}")
            };
            ai.key_status_lbl.set_text(&msg);
        }
        Ok((Some(key), SecretBackendKind::LocalFileFallback | SecretBackendKind::Unavailable)) => {
            let masked = mask_api_key(&key);
            set_badge_style(
                &ai.secret_backend_badge,
                "sumo-badge-warning",
                tr(locale, "本地 0600 文件", "Local 0600 File"),
            );
            let msg = if locale == AppLocale::EnUs {
                format!("Stored key (local 0600 fallback): {masked}")
            } else {
                format!("已保存密钥（本地 0600 降级文件）：{masked}")
            };
            ai.key_status_lbl.set_text(&msg);
        }
        Ok((None, SecretBackendKind::FreedesktopKeyring)) => {
            set_badge_style(
                &ai.secret_backend_badge,
                "sumo-badge-success",
                tr(locale, "系统密钥环就绪", "Keyring Ready"),
            );
            let msg = if protocol == AiApiProtocol::Ollama {
                tr(
                    locale,
                    "本地 Ollama 免密钥可用（如需认证也可在上方保存）",
                    "Local Ollama needs no API Key (optional)",
                )
            } else {
                tr(
                    locale,
                    "系统密钥环就绪，尚未保存 API Key",
                    "Secret Service ready; no API Key saved yet",
                )
            };
            ai.key_status_lbl.set_text(msg);
        }
        Ok((None, SecretBackendKind::LocalFileFallback | SecretBackendKind::Unavailable)) => {
            if protocol == AiApiProtocol::Ollama {
                set_badge_style(
                    &ai.secret_backend_badge,
                    "sumo-badge-warning",
                    tr(locale, "本地 Ollama 免密钥", "Ollama No-Key"),
                );
                ai.key_status_lbl.set_text(tr(
                    locale,
                    "当前使用本地 Ollama 协议，无需 API Key",
                    "Local Ollama protocol does not require an API Key",
                ));
            } else if allow_insecure {
                set_badge_style(
                    &ai.secret_backend_badge,
                    "sumo-badge-warning",
                    tr(locale, "本地 0600 降级可用", "0600 Fallback Allowed"),
                );
                ai.key_status_lbl.set_text(tr(
                    locale,
                    "系统 Secret Service 不可用；已授权降级保存至本地 0600 文件（当前未存密钥）",
                    "Secret Service unavailable; local 0600 fallback authorized (no key saved yet)",
                ));
            } else {
                set_badge_style(
                    &ai.secret_backend_badge,
                    "sumo-badge-danger",
                    tr(
                        locale,
                        "密钥环不可用 · 禁止明文降级",
                        "Keyring Unavailable · Blocked",
                    ),
                );
                ai.key_status_lbl.add_css_class("sumo-validation-err");
                ai.key_status_lbl.set_text(tr(
                    locale,
                    "未检测到 Freedesktop Secret Service，且已禁止明文降级写入。除非开启下方降级开关，否则无法保存密钥。",
                    "Freedesktop Secret Service unavailable and local fallback is disabled. Key saving is blocked unless fallback is toggled on below.",
                ));
            }
        }
        Err(err) => {
            set_badge_style(
                &ai.secret_backend_badge,
                "sumo-badge-danger",
                tr(locale, "密钥服务异常", "Secret Error"),
            );
            ai.key_status_lbl.add_css_class("sumo-validation-err");
            ai.key_status_lbl.set_text(&err.to_string());
        }
    }
}

fn handle_save_api_key(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let locale = inner.state.config().locale;
    let raw_key = ai.api_key_entry.text().to_string();
    if raw_key.trim().is_empty() {
        show_toast(
            &inner.toast_weak,
            tr(
                locale,
                "请先输入有效的 API Key",
                "Please enter an API Key first",
            ),
        );
        return;
    }

    let allow_insecure = ai.insecure_fallback_switch.is_active();
    let secret_path = inner
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");
    let my_gen = inner.ui_gen.get();
    let masked_preview = mask_api_key(&raw_key);

    let (tx, rx) = async_channel::bounded::<Result<SecretBackendKind, SecretError>>(1);
    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let res = store.save_api_key(&raw_key, allow_insecure).await;
        let _ = tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.ui_gen.get() != my_gen {
            return;
        }
        let Some(ai_ref) = inner_ref.ai_controls.borrow().clone() else {
            return;
        };

        ai_ref
            .key_status_lbl
            .remove_css_class("sumo-validation-err");
        match res {
            Ok(SecretBackendKind::FreedesktopKeyring) => {
                ai_ref.api_key_entry.set_text("");
                set_badge_style(
                    &ai_ref.secret_backend_badge,
                    "sumo-badge-success",
                    tr(locale, "系统密钥环", "Secret Service"),
                );
                let msg = if locale == AppLocale::EnUs {
                    format!("API Key saved to Secret Service ({masked_preview})")
                } else {
                    format!("API Key 已安全存入系统密钥环（{masked_preview}）")
                };
                ai_ref.key_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
            Ok(SecretBackendKind::LocalFileFallback) => {
                ai_ref.api_key_entry.set_text("");
                set_badge_style(
                    &ai_ref.secret_backend_badge,
                    "sumo-badge-warning",
                    tr(locale, "本地 0600 文件", "Local 0600 File"),
                );
                let msg = if locale == AppLocale::EnUs {
                    format!("API Key saved to local 0600 file ({masked_preview})")
                } else {
                    format!("API Key 已存入本地 0600 降级文件（{masked_preview}）")
                };
                ai_ref.key_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
            Ok(SecretBackendKind::Unavailable) => {
                refresh_secret_status(&inner_ref);
            }
            Err(SecretError::KeyringUnavailable(reason)) => {
                set_badge_style(
                    &ai_ref.secret_backend_badge,
                    "sumo-badge-danger",
                    tr(
                        locale,
                        "密钥环不可用 · 已拒绝降级保存",
                        "Keyring Unavailable · Refused",
                    ),
                );
                ai_ref.key_status_lbl.add_css_class("sumo-validation-err");
                let msg = if locale == AppLocale::EnUs {
                    format!(
                        "Refused insecure save: Secret Service unavailable ({reason}). Toggle local 0600 fallback on if intended."
                    )
                } else {
                    format!(
                        "已拒绝不安全保存：系统 Secret Service 不可用（{reason}）。如需保存请先开启本地 0600 降级开关。"
                    )
                };
                ai_ref.key_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
            Err(err) => {
                ai_ref.key_status_lbl.add_css_class("sumo-validation-err");
                let msg = err.to_string();
                ai_ref.key_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
        }
    });
}

fn handle_clear_api_key(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let locale = inner.state.config().locale;
    let secret_path = inner
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");
    let my_gen = inner.ui_gen.get();
    ai.api_key_entry.set_text("");

    let (tx, rx) = async_channel::bounded::<Result<(), SecretError>>(1);
    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let res = store.delete_api_key().await;
        let _ = tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.ui_gen.get() != my_gen {
            return;
        }
        match res {
            Ok(()) => {
                show_toast(
                    &inner_ref.toast_weak,
                    tr(locale, "已清除保存的 API Key", "Saved API Key cleared"),
                );
                refresh_secret_status(&inner_ref);
            }
            Err(err) => show_toast(&inner_ref.toast_weak, &err.to_string()),
        }
    });
}

/// Resolves an API key from inline entry text or `SecretStore`, surfacing `SecretError` for remote protocols.
pub async fn resolve_settings_gateway_api_key(
    inline_key: &str,
    store: &SecretStore,
    allow_insecure: bool,
    protocol: AiApiProtocol,
) -> Result<String, AiGatewayError> {
    let trimmed = inline_key.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    match store.load_api_key(allow_insecure).await {
        Ok((Some(k), _)) => Ok(k),
        Ok((None, _)) => Ok(String::new()),
        Err(err) if protocol == AiApiProtocol::Ollama => {
            let _ = err;
            Ok(String::new())
        }
        Err(err) => Err(AiGatewayError::MissingApiKey(err.to_string())),
    }
}

fn handle_fetch_models(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let cfg = inner.state.config();
    let locale = cfg.locale;
    let protocol = ai.protocol.get();
    let base_url = match validate_ai_endpoint_url(&ai.base_url_entry.text()) {
        Ok(u) => u,
        Err(err) => {
            show_toast(&inner.toast_weak, &err.to_string());
            return;
        }
    };

    let inline_key = ai.api_key_entry.text().trim().to_string();
    let allow_insecure = ai.insecure_fallback_switch.is_active();
    let secret_path = inner
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");
    let my_gen = inner.ui_gen.get();

    ai.fetch_models_btn.set_sensitive(false);
    ai.action_status_lbl.remove_css_class("sumo-validation-err");
    ai.action_status_lbl.set_text(tr(
        locale,
        "正在拉取模型列表...",
        "Fetching available models...",
    ));

    let (tx, rx) = async_channel::bounded::<Result<Vec<AiModelInfo>, AiGatewayError>>(1);
    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let res =
            match resolve_settings_gateway_api_key(&inline_key, &store, allow_insecure, protocol)
                .await
            {
                Ok(resolved_key) => fetch_gateway_models(protocol, &base_url, &resolved_key).await,
                Err(err) => Err(err),
            };
        let _ = tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.ui_gen.get() != my_gen {
            return;
        }
        let Some(ai_ref) = inner_ref.ai_controls.borrow().clone() else {
            return;
        };

        ai_ref.fetch_models_btn.set_sensitive(true);
        match res {
            Ok(models) => {
                while let Some(child) = ai_ref.models_list.first_child() {
                    ai_ref.models_list.remove(&child);
                }
                for m in &models {
                    let row = gtk4::ListBoxRow::new();
                    row.set_widget_name(&m.id);
                    let bx = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                    bx.set_margin_top(4);
                    bx.set_margin_bottom(4);
                    bx.set_margin_start(8);
                    bx.set_margin_end(8);
                    let id_lbl = gtk4::Label::new(Some(&m.id));
                    id_lbl.set_xalign(0.0);
                    id_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    bx.append(&id_lbl);
                    if let Some(sub) = m.label.as_deref().or(m.owned_by.as_deref()) {
                        let sub_lbl = gtk4::Label::new(Some(sub));
                        sub_lbl.add_css_class("caption");
                        sub_lbl.add_css_class("sumo-muted");
                        sub_lbl.set_xalign(0.0);
                        bx.append(&sub_lbl);
                    }
                    row.set_child(Some(&bx));
                    ai_ref.models_list.append(&row);
                }
                let msg = if locale == AppLocale::EnUs {
                    format!("Fetched {} models", models.len())
                } else {
                    format!("已拉取 {} 个可用模型，请在弹出列表选择", models.len())
                };
                ai_ref.action_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
                ai_ref.models_popover.popup();
            }
            Err(err) => {
                let msg = err.to_string();
                ai_ref
                    .action_status_lbl
                    .add_css_class("sumo-validation-err");
                ai_ref.action_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
        }
    });
}

fn handle_save_ai_config(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let locale = inner.state.config().locale;
    let normalized_url = match validate_ai_endpoint_url(&ai.base_url_entry.text()) {
        Ok(u) => u,
        Err(err) => {
            let msg = err.to_string();
            ai.action_status_lbl.add_css_class("sumo-validation-err");
            ai.action_status_lbl.set_text(&msg);
            show_toast(&inner.toast_weak, &msg);
            return;
        }
    };

    let model = ai.model_entry.text().trim().to_string();
    if model.is_empty() {
        let msg = tr(locale, "请填写模型名称", "Model name cannot be empty");
        ai.action_status_lbl.add_css_class("sumo-validation-err");
        ai.action_status_lbl.set_text(msg);
        show_toast(&inner.toast_weak, msg);
        return;
    }

    let pause_ms = (ai.pause_ms_spin.value().round() as u64).clamp(200, 1200);
    let next_ai = AiSettingsConfig {
        enabled: ai.enable_switch.is_active(),
        preset_id: ai.preset_id.get().to_string(),
        protocol: ai.protocol.get(),
        base_url: normalized_url,
        model,
        thinking_depth: ai.thinking_depth.get(),
        pause_threshold_mode: ai.pause_mode.get(),
        custom_pause_threshold_ms: pause_ms,
        allow_insecure_key_fallback: ai.insecure_fallback_switch.is_active(),
    };

    inner.state.set_ai_config(next_ai);
    ai.action_status_lbl.remove_css_class("sumo-validation-err");
    let msg = tr(
        locale,
        "AI 配置已保存至 config.toml（密钥独立保管）",
        "AI settings saved to config.toml (API key kept separate)",
    );
    ai.action_status_lbl.set_text(msg);
    show_toast(&inner.toast_weak, msg);
}

fn handle_test_ai_connection(inner: &Rc<SettingsInner>) {
    let Some(ai) = inner.ai_controls.borrow().clone() else {
        return;
    };
    let locale = inner.state.config().locale;
    let protocol = ai.protocol.get();
    let base_url = match validate_ai_endpoint_url(&ai.base_url_entry.text()) {
        Ok(u) => u,
        Err(err) => {
            let msg = err.to_string();
            ai.action_status_lbl.add_css_class("sumo-validation-err");
            ai.action_status_lbl.set_text(&msg);
            show_toast(&inner.toast_weak, &msg);
            return;
        }
    };
    let model = ai.model_entry.text().trim().to_string();
    if model.is_empty() {
        let msg = tr(
            locale,
            "请先填写模型名称",
            "Please enter a model name first",
        );
        ai.action_status_lbl.add_css_class("sumo-validation-err");
        ai.action_status_lbl.set_text(msg);
        show_toast(&inner.toast_weak, msg);
        return;
    }

    let inline_key = ai.api_key_entry.text().trim().to_string();
    let allow_insecure = ai.insecure_fallback_switch.is_active();
    let secret_path = inner
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");
    let my_gen = inner.ui_gen.get();

    ai.test_conn_btn.set_sensitive(false);
    ai.action_status_lbl.remove_css_class("sumo-validation-err");
    ai.action_status_lbl.set_text(tr(
        locale,
        "正在测试大模型连通性...",
        "Testing AI gateway connectivity...",
    ));

    let (tx, rx) = async_channel::bounded::<Result<(u64, String), AiGatewayError>>(1);
    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let res =
            match resolve_settings_gateway_api_key(&inline_key, &store, allow_insecure, protocol)
                .await
            {
                Ok(resolved_key) => {
                    test_gateway_connection(protocol, &base_url, &model, &resolved_key).await
                }
                Err(err) => Err(err),
            };
        let _ = tx.send(res).await;
    });

    let inner_weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };
        let Some(inner_ref) = inner_weak.upgrade() else {
            return;
        };
        if inner_ref.ui_gen.get() != my_gen {
            return;
        }
        let Some(ai_ref) = inner_ref.ai_controls.borrow().clone() else {
            return;
        };

        ai_ref.test_conn_btn.set_sensitive(true);
        match res {
            Ok((latency_ms, preview)) => {
                ai_ref
                    .action_status_lbl
                    .remove_css_class("sumo-validation-err");
                let msg = if locale == AppLocale::EnUs {
                    format!("Connected ({latency_ms} ms): {preview}")
                } else {
                    format!("连接正常（{latency_ms} ms）：{preview}")
                };
                ai_ref.action_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
            Err(err) => {
                let msg = err.to_string();
                ai_ref
                    .action_status_lbl
                    .add_css_class("sumo-validation-err");
                ai_ref.action_status_lbl.set_text(&msg);
                show_toast(&inner_ref.toast_weak, &msg);
            }
        }
    });
}
