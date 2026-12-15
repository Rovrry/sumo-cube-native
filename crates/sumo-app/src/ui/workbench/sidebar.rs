//! Left workbench sidebar: puzzle dimension switcher, collapsible method folders (`CFOP`/`ZB`),
//! mastery progress bars, case groups, and `builtIn`-protected CRUD dialogs.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::{localize_builtin_label, AppLocale, CubeMode, EntityType, ModuleRecord, SetRecord};

use crate::app_state::{AppState, StateEvent};
use crate::ui::dialogs::{
    attach_dialog_toast_overlay, clear_box_children, present_destructive_confirm, show_toast, tr,
};

const MODULE_SWATCH_COLORS: [&str; 6] = [
    "#0EA5E9", "#10B981", "#6366F1", "#F59E0B", "#EF4444", "#EC4899",
];

/// Left navigation pane of the 3-pane workbench.
#[derive(Clone)]
pub struct SidebarPane {
    root: gtk4::Box,
    inner: Rc<SidebarInner>,
}

struct SidebarInner {
    state: AppState,
    window_weak: gtk4::glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: gtk4::glib::WeakRef<adw::ToastOverlay>,
    mode_buttons: Vec<(CubeMode, gtk4::ToggleButton)>,
    syncing_mode: Cell<bool>,
    modules_title: gtk4::Label,
    add_module_btn: gtk4::Button,
    modules_list: gtk4::Box,
    sets_title: gtk4::Label,
    add_set_btn: gtk4::Button,
    sets_list: gtk4::Box,
    expanded_folders: RefCell<HashMap<String, bool>>,
}

impl SidebarPane {
    /// Builds the left sidebar wired to `state`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
    ) -> Self {
        let locale = state.config().locale;
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.add_css_class("sumo-sidebar");
        root.set_overflow(gtk4::Overflow::Hidden);
        root.set_size_request(238, -1);
        root.set_vexpand(true);

        // Top 2x2 / 3x3 / 4x4 segmented puzzle switcher
        let mode_wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        mode_wrap.add_css_class("sumo-segmented");
        mode_wrap.set_margin_top(12);
        mode_wrap.set_margin_bottom(10);
        mode_wrap.set_margin_start(12);
        mode_wrap.set_margin_end(12);
        mode_wrap.set_homogeneous(true);

        let mut mode_buttons = Vec::with_capacity(CubeMode::ALL.len());
        let mut group_head: Option<gtk4::ToggleButton> = None;
        for mode in CubeMode::ALL {
            let label = match mode {
                CubeMode::Cube2x2 => "2×2",
                CubeMode::Cube3x3 => "3×3",
                CubeMode::Cube4x4 => "4×4",
            };
            let btn = gtk4::ToggleButton::with_label(label);
            btn.add_css_class("sumo-seg-btn");
            if let Some(ref head) = group_head {
                btn.set_group(Some(head));
            } else {
                group_head = Some(btn.clone());
            }
            mode_wrap.append(&btn);
            mode_buttons.push((mode, btn));
        }
        root.append(&mode_wrap);

        // Scrollable sidebar body
        let scroll = gtk4::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hexpand(false);
        scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        content.set_margin_top(4);
        content.set_margin_bottom(14);
        content.set_margin_start(10);
        content.set_margin_end(10);

        // Modules section header
        let mod_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let modules_title = gtk4::Label::new(Some(sumo_core::t("nav.systems", locale)));
        modules_title.add_css_class("sumo-section-title");
        modules_title.set_xalign(0.0);
        modules_title.set_hexpand(true);
        let add_module_btn = gtk4::Button::from_icon_name("list-add-symbolic");
        add_module_btn.add_css_class("flat");
        add_module_btn.set_tooltip_text(Some(sumo_core::t("nav.newModule", locale)));
        mod_hdr.append(&modules_title);
        mod_hdr.append(&add_module_btn);
        content.append(&mod_hdr);

        let modules_list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        content.append(&modules_list);

        // Separator
        let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        sep.set_margin_top(4);
        sep.set_margin_bottom(2);
        content.append(&sep);

        // Sets section header
        let set_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let sets_title = gtk4::Label::new(Some(sumo_core::t("nav.sets", locale)));
        sets_title.add_css_class("sumo-section-title");
        sets_title.set_xalign(0.0);
        sets_title.set_hexpand(true);
        let add_set_btn = gtk4::Button::from_icon_name("list-add-symbolic");
        add_set_btn.add_css_class("flat");
        add_set_btn.set_tooltip_text(Some(sumo_core::t("nav.newSet", locale)));
        set_hdr.append(&sets_title);
        set_hdr.append(&add_set_btn);
        content.append(&set_hdr);

        let sets_list = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        content.append(&sets_list);

        scroll.set_child(Some(&content));
        root.append(&scroll);

        let inner = Rc::new(SidebarInner {
            state,
            window_weak: window.downgrade(),
            toast_weak: toast_overlay.downgrade(),
            mode_buttons: mode_buttons.clone(),
            syncing_mode: Cell::new(false),
            modules_title,
            add_module_btn: add_module_btn.clone(),
            modules_list,
            sets_title,
            add_set_btn: add_set_btn.clone(),
            sets_list,
            expanded_folders: RefCell::new(HashMap::new()),
        });

        // Connect mode switcher
        for (mode, btn) in mode_buttons {
            let inner_weak = Rc::downgrade(&inner);
            btn.connect_toggled(move |toggle| {
                if !toggle.is_active() {
                    return;
                }
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_mode.get() {
                    return;
                }
                let already = inner_ref.state.borrow().current_mode == mode;
                if !already {
                    inner_ref.state.set_cube_mode(mode);
                }
            });
        }

        // Connect Add Module
        {
            let inner_weak = Rc::downgrade(&inner);
            add_module_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    present_module_dialog(&inner_ref, None);
                }
            });
        }

        // Connect Add Set
        {
            let inner_weak = Rc::downgrade(&inner);
            add_set_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    present_set_dialog(&inner_ref, None);
                }
            });
        }

        let pane = Self { root, inner };
        pane.refresh();
        pane
    }

    /// Returns the root widget of the sidebar.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Rebinds mode toggle state, module progress list, and set list from `AppState`.
    pub fn refresh(&self) {
        refresh_sidebar(&self.inner);
    }
}

fn refresh_sidebar(inner: &Rc<SidebarInner>) {
    let (
        locale,
        current_mode,
        selected_mod_id,
        selected_set_id,
        modules,
        mod_progress,
        sets,
        set_counts,
    ) = {
        let guard = inner.state.borrow();
        let locale = guard.config.locale;
        let current_mode = guard.current_mode;
        let selected_mod_id = guard.selected_module_id;
        let selected_set_id = guard.selected_set_id;
        let modules = guard.storage.list_modules(current_mode).unwrap_or_default();

        let mut mod_progress = HashMap::with_capacity(modules.len());
        for m in &modules {
            if let Some(id) = m.id {
                if let Ok(prog) = guard.storage.module_progress(id) {
                    mod_progress.insert(id, prog);
                }
            }
        }

        let sets = selected_mod_id
            .and_then(|mid| guard.storage.list_sets(mid).ok())
            .unwrap_or_default();
        let mut set_counts = HashMap::with_capacity(sets.len());
        for s in &sets {
            if let Some(sid) = s.id {
                let count = guard
                    .storage
                    .list_states_in_set(sid)
                    .map_or(0, |list| list.len());
                set_counts.insert(sid, count);
            }
        }

        (
            locale,
            current_mode,
            selected_mod_id,
            selected_set_id,
            modules,
            mod_progress,
            sets,
            set_counts,
        )
    };

    // Sync mode buttons without triggering set_cube_mode loop
    inner.syncing_mode.set(true);
    for (mode, btn) in &inner.mode_buttons {
        btn.set_active(*mode == current_mode);
    }
    inner.syncing_mode.set(false);

    inner
        .modules_title
        .set_text(sumo_core::t("nav.systems", locale));
    inner
        .add_module_btn
        .set_tooltip_text(Some(sumo_core::t("nav.newModule", locale)));
    inner.sets_title.set_text(sumo_core::t("nav.sets", locale));
    inner
        .add_set_btn
        .set_tooltip_text(Some(sumo_core::t("nav.newSet", locale)));
    inner.add_set_btn.set_sensitive(selected_mod_id.is_some());

    // Rebuild modules list with folder grouping
    clear_box_children(&inner.modules_list);
    if modules.is_empty() {
        let empty_lbl = gtk4::Label::new(Some(sumo_core::t("nav.emptyModules", locale)));
        empty_lbl.set_wrap(true);
        empty_lbl.set_xalign(0.0);
        empty_lbl.add_css_class("sumo-muted");
        empty_lbl.set_margin_start(6);
        empty_lbl.set_margin_end(6);
        inner.modules_list.append(&empty_lbl);
    } else {
        let mut rendered_folders: HashSet<String> = HashSet::new();
        for module in &modules {
            if let Some(folder_name) = module.folder.as_deref().filter(|s| !s.trim().is_empty()) {
                if rendered_folders.insert(folder_name.to_string()) {
                    let group_members: Vec<&ModuleRecord> = modules
                        .iter()
                        .filter(|m| m.folder.as_deref() == Some(folder_name))
                        .collect();
                    let folder_box = build_folder_group_widget(
                        inner,
                        folder_name,
                        &group_members,
                        selected_mod_id,
                        &mod_progress,
                        locale,
                    );
                    inner.modules_list.append(&folder_box);
                }
            } else {
                let row = build_module_row(
                    inner,
                    module,
                    selected_mod_id == module.id,
                    mod_progress.get(&module.id.unwrap_or(-1)).copied(),
                    locale,
                );
                inner.modules_list.append(&row);
            }
        }
    }

    // Rebuild sets list
    clear_box_children(&inner.sets_list);
    if sets.is_empty() {
        let empty_sets = gtk4::Label::new(Some(tr(locale, "暂无状态集", "No groups yet")));
        empty_sets.set_xalign(0.0);
        empty_sets.add_css_class("sumo-muted");
        empty_sets.set_margin_start(6);
        inner.sets_list.append(&empty_sets);
    } else {
        for set_rec in &sets {
            let count = set_rec
                .id
                .and_then(|id| set_counts.get(&id).copied())
                .unwrap_or(0);
            let row = build_set_row(inner, set_rec, selected_set_id == set_rec.id, count, locale);
            inner.sets_list.append(&row);
        }
    }
}

fn build_folder_group_widget(
    inner: &Rc<SidebarInner>,
    folder_name: &str,
    members: &[&ModuleRecord],
    selected_mod_id: Option<i64>,
    mod_progress: &HashMap<i64, sumo_storage::ModuleProgress>,
    locale: AppLocale,
) -> gtk4::Box {
    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

    let contains_selected = members.iter().any(|m| m.id == selected_mod_id);
    let expanded = {
        let mut map = inner.expanded_folders.borrow_mut();
        let entry = map.entry(folder_name.to_string()).or_insert(true);
        if contains_selected {
            *entry = true;
        }
        *entry
    };

    let header_btn = gtk4::Button::new();
    header_btn.add_css_class("flat");
    header_btn.add_css_class("sumo-folder-header");

    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let arrow = gtk4::Image::from_icon_name(if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    });
    let folder_lbl = gtk4::Label::new(Some(folder_name));
    folder_lbl.set_xalign(0.0);
    folder_lbl.set_hexpand(true);
    folder_lbl.add_css_class("sumo-folder-title");

    let total_mastered: usize = members
        .iter()
        .filter_map(|m| m.id.and_then(|id| mod_progress.get(&id)))
        .map(|p| p.mastered)
        .sum();
    let total_cases: usize = members
        .iter()
        .filter_map(|m| m.id.and_then(|id| mod_progress.get(&id)))
        .map(|p| p.total)
        .sum();
    let count_lbl = gtk4::Label::new(Some(&format!("{total_mastered}/{total_cases}")));
    count_lbl.add_css_class("sumo-muted");
    count_lbl.add_css_class("caption");

    hdr_row.append(&arrow);
    hdr_row.append(&folder_lbl);
    hdr_row.append(&count_lbl);
    header_btn.set_child(Some(&hdr_row));

    let revealer = gtk4::Revealer::new();
    revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
    revealer.set_reveal_child(expanded);

    let children_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    children_box.set_margin_start(10);
    for module in members {
        let row = build_module_row(
            inner,
            module,
            selected_mod_id == module.id,
            module.id.and_then(|id| mod_progress.get(&id).copied()),
            locale,
        );
        children_box.append(&row);
    }
    revealer.set_child(Some(&children_box));

    {
        let inner_weak = Rc::downgrade(inner);
        let revealer_weak = revealer.downgrade();
        let arrow_weak = arrow.downgrade();
        let folder_key = folder_name.to_string();
        header_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let next_state = {
                let mut map = inner_ref.expanded_folders.borrow_mut();
                let current = map.get(&folder_key).copied().unwrap_or(true);
                let next = !current;
                map.insert(folder_key.clone(), next);
                next
            };
            if let Some(rev) = revealer_weak.upgrade() {
                rev.set_reveal_child(next_state);
            }
            if let Some(img) = arrow_weak.upgrade() {
                img.set_icon_name(Some(if next_state {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
        });
    }

    container.append(&header_btn);
    container.append(&revealer);
    container
}

fn build_module_row(
    inner: &Rc<SidebarInner>,
    module: &ModuleRecord,
    selected: bool,
    progress: Option<sumo_storage::ModuleProgress>,
    locale: AppLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.add_css_class("sumo-sidebar-row");
    if selected {
        row.add_css_class("selected");
    }

    let select_btn = gtk4::Button::new();
    select_btn.add_css_class("flat");
    select_btn.set_hexpand(true);

    let btn_vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let dot = build_color_dot(&module.color);
    let name_lbl = gtk4::Label::new(Some(localize_builtin_label(&module.name, locale)));
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let prog = progress.unwrap_or(sumo_storage::ModuleProgress {
        mastered: 0,
        total: 0,
        percent: 0,
    });
    let prog_lbl = gtk4::Label::new(Some(&format!("{}/{}", prog.mastered, prog.total)));
    prog_lbl.add_css_class("sumo-muted");
    prog_lbl.add_css_class("caption");

    top.append(&dot);
    top.append(&name_lbl);
    top.append(&prog_lbl);
    btn_vbox.append(&top);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("sumo-mini-progress");
    let fraction = if prog.total == 0 {
        0.0
    } else {
        (prog.mastered as f64 / prog.total as f64).clamp(0.0, 1.0)
    };
    bar.set_fraction(fraction);
    btn_vbox.append(&bar);

    select_btn.set_child(Some(&btn_vbox));

    if let Some(mod_id) = module.id {
        let inner_weak = Rc::downgrade(inner);
        select_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                inner_ref.state.select_module(Some(mod_id));
            }
        });
    }
    row.append(&select_btn);

    if module.entity_type == EntityType::Custom {
        let edit_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
        edit_btn.add_css_class("flat");
        edit_btn.set_valign(gtk4::Align::Center);
        edit_btn.set_tooltip_text(Some(tr(locale, "重命名模块", "Rename Module")));
        {
            let inner_weak = Rc::downgrade(inner);
            let mod_clone = module.clone();
            edit_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    present_module_dialog(&inner_ref, Some(mod_clone.clone()));
                }
            });
        }
        row.append(&edit_btn);

        if let Some(mod_id) = module.id {
            let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            del_btn.add_css_class("flat");
            del_btn.set_valign(gtk4::Align::Center);
            del_btn.set_tooltip_text(Some(sumo_core::t("common.delete", locale)));
            {
                let inner_weak = Rc::downgrade(inner);
                let mod_name = module.name.clone();
                del_btn.connect_clicked(move |_| {
                    let Some(inner_ref) = inner_weak.upgrade() else {
                        return;
                    };
                    let Some(win) = inner_ref.window_weak.upgrade() else {
                        return;
                    };
                    let heading = tr(locale, "删除自定义模块", "Delete Custom Module");
                    let body = if locale == AppLocale::EnUs {
                        format!("Delete custom module \"{mod_name}\" and its unshared cases?")
                    } else {
                        format!("确定删除自定义模块「{mod_name}」及其独有的状态与公式吗？")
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
                                let res = guard.storage.delete_module(mod_id);
                                if res.is_ok() {
                                    guard.sync_selection_defaults();
                                }
                                res
                            };
                            match res {
                                Ok(()) => {
                                    r.state.notify(StateEvent::LibraryMutated);
                                    r.state.notify(StateEvent::SelectionChanged);
                                    show_toast(
                                        &r.toast_weak,
                                        tr(locale, "已删除模块", "Module deleted"),
                                    );
                                }
                                Err(err) => {
                                    show_toast(&r.toast_weak, &err.to_string());
                                }
                            }
                        },
                    );
                });
            }
            row.append(&del_btn);
        }
    }

    row
}

fn build_set_row(
    inner: &Rc<SidebarInner>,
    set_rec: &SetRecord,
    selected: bool,
    count: usize,
    locale: AppLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.add_css_class("sumo-sidebar-row");
    if selected {
        row.add_css_class("selected");
    }

    let btn = gtk4::Button::new();
    btn.add_css_class("flat");
    btn.set_hexpand(true);

    let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let label = gtk4::Label::new(Some(localize_builtin_label(&set_rec.name, locale)));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let count_lbl = gtk4::Label::new(Some(&count.to_string()));
    count_lbl.add_css_class("sumo-pill");

    hbox.append(&label);
    hbox.append(&count_lbl);
    btn.set_child(Some(&hbox));

    if let Some(set_id) = set_rec.id {
        let inner_weak = Rc::downgrade(inner);
        btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                inner_ref.state.select_set(Some(set_id));
            }
        });
    }
    row.append(&btn);

    if set_rec.entity_type == EntityType::Custom {
        let edit_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
        edit_btn.add_css_class("flat");
        edit_btn.set_valign(gtk4::Align::Center);
        edit_btn.set_tooltip_text(Some(tr(locale, "重命名状态集", "Rename Group")));
        {
            let inner_weak = Rc::downgrade(inner);
            let set_clone = set_rec.clone();
            edit_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    present_set_dialog(&inner_ref, Some(set_clone.clone()));
                }
            });
        }
        row.append(&edit_btn);

        if let Some(set_id) = set_rec.id {
            let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
            del_btn.add_css_class("flat");
            del_btn.set_valign(gtk4::Align::Center);
            del_btn.set_tooltip_text(Some(sumo_core::t("common.delete", locale)));
            {
                let inner_weak = Rc::downgrade(inner);
                let set_name = set_rec.name.clone();
                del_btn.connect_clicked(move |_| {
                    let Some(inner_ref) = inner_weak.upgrade() else {
                        return;
                    };
                    let Some(win) = inner_ref.window_weak.upgrade() else {
                        return;
                    };
                    let heading = tr(locale, "删除状态集", "Delete Group");
                    let body = if locale == AppLocale::EnUs {
                        format!(
                            "Delete custom group \"{set_name}\"? Shared states and formulas stay in \"All Cases\"."
                        )
                    } else {
                        format!(
                            "确定删除自定义状态集「{set_name}」吗？（状态本体与公式将保留在「全部状态」中）"
                        )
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
                                let res = guard.storage.delete_set(set_id);
                                if res.is_ok() {
                                    guard.sync_selection_defaults();
                                }
                                res
                            };
                            match res {
                                Ok(()) => {
                                    r.state.notify(StateEvent::LibraryMutated);
                                    r.state.notify(StateEvent::SelectionChanged);
                                    show_toast(
                                        &r.toast_weak,
                                        tr(locale, "已删除状态集", "Group deleted"),
                                    );
                                }
                                Err(err) => {
                                    show_toast(&r.toast_weak, &err.to_string());
                                }
                            }
                        },
                    );
                });
            }
            row.append(&del_btn);
        }
    }

    row
}

fn present_module_dialog(inner: &Rc<SidebarInner>, existing: Option<ModuleRecord>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let locale = inner.state.config().locale;
    let is_edit = existing.is_some();

    let dialog = adw::Dialog::new();
    dialog.set_title(if is_edit {
        tr(locale, "重命名自定义模块", "Rename Custom Module")
    } else {
        sumo_core::t("nav.newModule", locale)
    });
    dialog.set_content_width(420);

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

    let name_entry = gtk4::Entry::new();
    name_entry.set_placeholder_text(Some(tr(
        locale,
        "模块名称（必填）",
        "Module name (required)",
    )));
    if let Some(ref m) = existing {
        name_entry.set_text(&m.name);
    }

    let desc_entry = gtk4::Entry::new();
    desc_entry.set_placeholder_text(Some(tr(
        locale,
        "模块说明（可选）",
        "Description (optional)",
    )));
    if let Some(ref m) = existing {
        desc_entry.set_text(&m.desc);
    }

    let folder_entry = gtk4::Entry::new();
    folder_entry.set_placeholder_text(Some(tr(
        locale,
        "折叠分组名（例如 CFOP / ZB，留空则不折叠）",
        "Folder group (e.g. CFOP / ZB, optional)",
    )));
    if let Some(ref m) = existing {
        folder_entry.set_text(m.folder.as_deref().unwrap_or(""));
    }

    let selected_color = Rc::new(RefCell::new(
        existing
            .as_ref()
            .map_or_else(|| MODULE_SWATCH_COLORS[0].to_string(), |m| m.color.clone()),
    ));
    let color_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let color_lbl = gtk4::Label::new(Some(tr(locale, "标签颜色", "Badge Color")));
    color_lbl.set_hexpand(true);
    color_lbl.set_xalign(0.0);
    color_row.append(&color_lbl);

    let mut head_btn: Option<gtk4::ToggleButton> = None;
    for hex in MODULE_SWATCH_COLORS {
        let toggle = gtk4::ToggleButton::new();
        toggle.add_css_class("sumo-wca-pill");
        toggle.set_child(Some(&build_color_dot(hex)));
        if let Some(ref h) = head_btn {
            toggle.set_group(Some(h));
        } else {
            head_btn = Some(toggle.clone());
        }
        toggle.set_active(selected_color.borrow().eq_ignore_ascii_case(hex));
        let slot = Rc::clone(&selected_color);
        toggle.connect_toggled(move |b| {
            if b.is_active() {
                *slot.borrow_mut() = hex.to_string();
            }
        });
        color_row.append(&toggle);
    }

    body.append(&name_entry);
    body.append(&desc_entry);
    body.append(&folder_entry);
    body.append(&color_row);

    toolbar.set_content(Some(&body));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    {
        let inner_weak = Rc::downgrade(inner);
        let dw = dialog.downgrade();
        let name_w = name_entry.downgrade();
        let desc_w = desc_entry.downgrade();
        let folder_w = folder_entry.downgrade();
        let color_slot = Rc::clone(&selected_color);
        let existing_clone = existing;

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
                    tr(locale, "模块名称不能为空", "Module name cannot be empty"),
                );
                return;
            }
            let desc = desc_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let folder_raw = folder_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let folder = if folder_raw.trim().is_empty() {
                None
            } else {
                Some(folder_raw.trim().to_string())
            };
            let color = color_slot.borrow().clone();

            let res: Result<(), String> = {
                let mut guard = inner_ref.state.borrow_mut();
                let mode = guard.current_mode;
                if let Some(mut mod_rec) = existing_clone.clone() {
                    mod_rec.name = name.trim().to_string();
                    mod_rec.desc = desc.trim().to_string();
                    mod_rec.folder = folder;
                    mod_rec.color = color;
                    guard
                        .storage
                        .update_module(&mod_rec)
                        .map_err(|e| e.to_string())
                } else {
                    let next_sort = guard
                        .storage
                        .list_modules(mode)
                        .map(|list| i64::try_from(list.len()).unwrap_or(i64::MAX))
                        .unwrap_or(0);
                    let new_mod = ModuleRecord {
                        id: None,
                        name: name.trim().to_string(),
                        desc: desc.trim().to_string(),
                        entity_type: EntityType::Custom,
                        sort: next_sort,
                        cube_mode: mode,
                        color,
                        folder,
                        icon_svg: None,
                        create_time: String::new(),
                    };
                    match guard.storage.add_module(&new_mod) {
                        Ok(mod_id) => {
                            // Create default "全部状态" set inside the new custom module.
                            let default_set = SetRecord {
                                id: None,
                                module_id: mod_id,
                                name: "全部状态".to_string(),
                                desc: format!("{} 模块下的全部状态", name.trim()),
                                entity_type: EntityType::BuiltIn,
                                sort: 0,
                                cube_mode: mode,
                                create_time: String::new(),
                            };
                            match guard.storage.add_set(&default_set) {
                                Ok(set_id) => {
                                    guard.selected_module_id = Some(mod_id);
                                    guard.selected_set_id = Some(set_id);
                                    guard.selected_state_id = None;
                                    Ok(())
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
            };

            match res {
                Ok(()) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                    if !is_edit {
                        inner_ref.state.notify(StateEvent::SelectionChanged);
                    }
                    show_toast(
                        &inner_ref.toast_weak,
                        tr(locale, "模块已保存", "Module saved"),
                    );
                    if let Some(d) = dw.upgrade() {
                        d.close();
                    }
                }
                Err(msg) => show_toast(&dialog_toast_weak, &msg),
            }
        });
    }

    dialog.present(Some(&win));
}

fn present_set_dialog(inner: &Rc<SidebarInner>, existing: Option<SetRecord>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let (locale, selected_module_id) = {
        let guard = inner.state.borrow();
        (guard.config.locale, guard.selected_module_id)
    };
    let Some(module_id) = existing
        .as_ref()
        .map(|s| s.module_id)
        .or(selected_module_id)
    else {
        return;
    };
    let is_edit = existing.is_some();

    let dialog = adw::Dialog::new();
    dialog.set_title(if is_edit {
        tr(locale, "重命名状态集", "Rename Group")
    } else {
        sumo_core::t("nav.newSet", locale)
    });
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

    let name_entry = gtk4::Entry::new();
    name_entry.set_placeholder_text(Some(tr(
        locale,
        "状态集名称（必填）",
        "Group name (required)",
    )));
    if let Some(ref s) = existing {
        name_entry.set_text(&s.name);
    }

    let desc_entry = gtk4::Entry::new();
    desc_entry.set_placeholder_text(Some(tr(
        locale,
        "分组说明（可选）",
        "Description (optional)",
    )));
    if let Some(ref s) = existing {
        desc_entry.set_text(&s.desc);
    }

    body.append(&name_entry);
    body.append(&desc_entry);
    toolbar.set_content(Some(&body));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    {
        let inner_weak = Rc::downgrade(inner);
        let dw = dialog.downgrade();
        let name_w = name_entry.downgrade();
        let desc_w = desc_entry.downgrade();
        let existing_clone = existing;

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
                    tr(locale, "状态集名称不能为空", "Group name cannot be empty"),
                );
                return;
            }
            let desc = desc_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();

            let res: Result<(), String> = {
                let mut guard = inner_ref.state.borrow_mut();
                let mode = guard.current_mode;
                if let Some(mut set_rec) = existing_clone.clone() {
                    set_rec.name = name.trim().to_string();
                    set_rec.desc = desc.trim().to_string();
                    guard
                        .storage
                        .update_set(&set_rec)
                        .map_err(|e| e.to_string())
                } else {
                    let next_sort = guard
                        .storage
                        .list_sets(module_id)
                        .map(|list| i64::try_from(list.len()).unwrap_or(i64::MAX))
                        .unwrap_or(1);
                    let new_set = SetRecord {
                        id: None,
                        module_id,
                        name: name.trim().to_string(),
                        desc: desc.trim().to_string(),
                        entity_type: EntityType::Custom,
                        sort: next_sort,
                        cube_mode: mode,
                        create_time: String::new(),
                    };
                    match guard.storage.add_set(&new_set) {
                        Ok(set_id) => {
                            guard.selected_set_id = Some(set_id);
                            guard.selected_state_id = None;
                            guard.sync_selection_defaults();
                            Ok(())
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
            };

            match res {
                Ok(()) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                    if !is_edit {
                        inner_ref.state.notify(StateEvent::SelectionChanged);
                    }
                    show_toast(
                        &inner_ref.toast_weak,
                        tr(locale, "状态集已保存", "Group saved"),
                    );
                    if let Some(d) = dw.upgrade() {
                        d.close();
                    }
                }
                Err(msg) => show_toast(&dialog_toast_weak, &msg),
            }
        });
    }

    dialog.present(Some(&win));
}

fn build_color_dot(hex: &str) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(12);
    area.set_content_height(12);
    area.set_valign(gtk4::Align::Center);

    let (r, g, b) = parse_hex_rgb(hex).unwrap_or((14.0 / 255.0, 165.0 / 255.0, 233.0 / 255.0));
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

fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let s = hex.trim().strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    ))
}
