//! Settings, theme appearance, bilingual switcher, and JSON/snapshot backup management view.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chrono::Utc;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::{AppLocale, BackupRecord, CubeMode};

use crate::app_state::{AppState, StateEvent};
use crate::config::CaseCardScale;
use crate::theme::{AccentTheme, ThemeMode};
use crate::ui::dialogs::{
    attach_dialog_toast_overlay, clear_box_children, present_destructive_confirm, show_toast, tr,
};

/// Settings & Backup management page mounted inside `MainWindow`'s `ViewStack`.
#[derive(Clone)]
pub struct SettingsView {
    root: gtk4::ScrolledWindow,
    inner: Rc<SettingsInner>,
}

type SettingsUiKey = (ThemeMode, AccentTheme, AppLocale, CaseCardScale);

struct SettingsInner {
    state: AppState,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    on_refresh: Rc<dyn Fn()>,
    content_box: gtk4::Box,
    syncing: Cell<bool>,
    last_rendered_key: Cell<Option<SettingsUiKey>>,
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
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(820);
        clamp.set_margin_top(20);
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
            last_rendered_key: Cell::new(None),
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
                        );
                        if inner_ref.last_rendered_key.get() != Some(key) {
                            rebuild_settings_ui(&inner_ref);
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
            root.connect_destroy(move |_| {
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

    // 4. Local Snapshots List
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
