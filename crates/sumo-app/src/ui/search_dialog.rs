//! Global `Ctrl+K` SQLite FTS5 search modal dialog with puzzle scope filter and full keyboard
//! Up/Down/Enter navigation.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::color_scheme::remap_color_terms_in_text;
use sumo_core::{AppLocale, CubeColorPalette, CubeMode};
use sumo_storage::SearchHit;

use crate::app_state::AppState;
use crate::ui::dialogs::tr;

const SEARCH_RESULT_LIMIT: usize = 40;

/// Search puzzle filter scope in the `Ctrl+K` modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    AllModes,
    CurrentMode(CubeMode),
}

impl SearchScope {
    /// Converts scope into the `Option<CubeMode>` parameter accepted by [`Storage::search_states_fts`].
    pub const fn as_filter_mode(self) -> Option<CubeMode> {
        match self {
            SearchScope::AllModes => None,
            SearchScope::CurrentMode(m) => Some(m),
        }
    }
}

/// Computes the next highlighted list index for Up/Down arrow navigation inside a result list of `len`.
pub fn next_list_selection_index(
    current: Option<usize>,
    len: usize,
    delta: isize,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = current.unwrap_or(0).min(len - 1);
    let next = if delta >= 0 {
        cur.saturating_add(delta as usize).min(len - 1)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    };
    Some(next)
}

/// Formats a compact one-line subtitle for a [`SearchHit`] showing primary formulas or description.
pub fn format_hit_subtitle(
    hit: &SearchHit,
    palette: &CubeColorPalette,
    locale: AppLocale,
) -> String {
    let formula_part = hit
        .formulas_text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let remapped_desc = remap_color_terms_in_text(hit.desc.trim(), palette, locale);

    match (formula_part.is_empty(), remapped_desc.is_empty()) {
        (false, false) => format!("{formula_part}  ·  {remapped_desc}"),
        (false, true) => formula_part.to_string(),
        (true, false) => remapped_desc,
        (true, true) => tr(locale, "暂无公式记录", "No algorithms recorded").to_string(),
    }
}

struct SearchDialogState {
    app_state: AppState,
    locale: AppLocale,
    current_mode: CubeMode,
    palette: CubeColorPalette,
    scope: Cell<SearchScope>,
    hits: RefCell<Vec<SearchHit>>,
    search_entry: gtk4::SearchEntry,
    result_stack: gtk4::Stack,
    scroll: gtk4::ScrolledWindow,
    list_box: gtk4::ListBox,
    empty_label: gtk4::Label,
    dialog_weak: glib::WeakRef<adw::Dialog>,
    on_select: Rc<dyn Fn(CubeMode, i64)>,
}

/// Opens the `Ctrl+K` global FTS5 search dialog attached to `parent`.
pub fn open_search_dialog(
    parent: &impl IsA<gtk4::Window>,
    state: AppState,
    on_select: Rc<dyn Fn(CubeMode, i64)>,
) {
    let (locale, current_mode, palette) = {
        let guard = state.borrow();
        (guard.config.locale, guard.current_mode, state.palette())
    };

    let dialog = adw::Dialog::new();
    dialog.add_css_class("sumo-glass-dialog");
    dialog.set_title(tr(locale, "全局搜索 (Ctrl+K)", "Global Search (Ctrl+K)"));
    dialog.set_content_width(640);
    dialog.set_content_height(500);
    dialog.set_can_close(true);

    let toolbar = adw::ToolbarView::new();
    toolbar.set_top_bar_style(adw::ToolbarStyle::Flat);
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);
    toolbar.add_top_bar(&header);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(10);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);

    // Search input + Scope toggle
    let search_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let search_entry = gtk4::SearchEntry::new();
    search_entry.set_hexpand(true);
    search_entry.set_placeholder_text(Some(tr(
        locale,
        "搜索编码、状态名或公式（如 OLL-21、小鱼、R' U2）...",
        "Search code, name, or moves (e.g. OLL-21, Sune, R' U2)...",
    )));
    search_row.append(&search_entry);

    let scope_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    scope_box.add_css_class("sumo-segmented");

    let all_btn = gtk4::ToggleButton::with_label(tr(locale, "全部阶数", "All Cubes"));
    all_btn.add_css_class("sumo-seg-btn");
    all_btn.set_active(true);

    let cur_label = if locale == AppLocale::EnUs {
        format!("Current ({})", current_mode.as_str())
    } else {
        format!("当前 {}", current_mode.as_str())
    };
    let cur_btn = gtk4::ToggleButton::with_label(&cur_label);
    cur_btn.add_css_class("sumo-seg-btn");
    cur_btn.set_group(Some(&all_btn));

    scope_box.append(&all_btn);
    scope_box.append(&cur_btn);
    search_row.append(&scope_box);
    root.append(&search_row);

    // Result area Stack: hint | empty | list
    let result_stack = gtk4::Stack::new();
    result_stack.set_hexpand(true);
    result_stack.set_vexpand(true);

    let hint_label = gtk4::Label::new(Some(tr(
        locale,
        "输入关键词实时检索全库（支持中文、状态编码与公式撇号如 R' U2）；使用 ↑↓ 与 Enter 快捷跳转。",
        "Type to search cases and algorithms across SQLite FTS5 (supports R' U2 & CJK). Use ↑↓ and Enter to jump.",
    )));
    hint_label.add_css_class("sumo-muted");
    hint_label.set_wrap(true);
    hint_label.set_justify(gtk4::Justification::Center);
    hint_label.set_valign(gtk4::Align::Center);
    hint_label.set_halign(gtk4::Align::Center);

    let empty_label = gtk4::Label::new(Some(tr(
        locale,
        "未找到匹配的魔方状态",
        "No matching cube cases found",
    )));
    empty_label.add_css_class("sumo-muted");
    empty_label.set_valign(gtk4::Align::Center);
    empty_label.set_halign(gtk4::Align::Center);

    let list_box = gtk4::ListBox::new();
    list_box.set_selection_mode(gtk4::SelectionMode::Single);
    list_box.set_activate_on_single_click(true);
    list_box.add_css_class("boxed-list");

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scroll.set_child(Some(&list_box));

    result_stack.add_named(&hint_label, Some("hint"));
    result_stack.add_named(&empty_label, Some("empty"));
    result_stack.add_named(&scroll, Some("list"));
    result_stack.set_visible_child_name("hint");
    root.append(&result_stack);

    toolbar.set_content(Some(&root));
    dialog.set_child(Some(&toolbar));

    let dlg_state = Rc::new(SearchDialogState {
        app_state: state,
        locale,
        current_mode,
        palette,
        scope: Cell::new(SearchScope::AllModes),
        hits: RefCell::new(Vec::new()),
        search_entry: search_entry.clone(),
        result_stack,
        scroll,
        list_box: list_box.clone(),
        empty_label,
        dialog_weak: dialog.downgrade(),
        on_select,
    });

    // Scope toggles
    {
        let st_weak = Rc::downgrade(&dlg_state);
        all_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(st) = st_weak.upgrade() {
                st.scope.set(SearchScope::AllModes);
                run_live_search(&st);
            }
        });
    }
    {
        let st_weak = Rc::downgrade(&dlg_state);
        cur_btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(st) = st_weak.upgrade() {
                st.scope.set(SearchScope::CurrentMode(st.current_mode));
                run_live_search(&st);
            }
        });
    }

    // Live FTS5 search on text change
    {
        let st_weak = Rc::downgrade(&dlg_state);
        search_entry.connect_search_changed(move |_| {
            if let Some(st) = st_weak.upgrade() {
                run_live_search(&st);
            }
        });
    }

    // Escape in SearchEntry closes dialog cleanly
    {
        let dw = dialog.downgrade();
        search_entry.connect_stop_search(move |_| {
            if let Some(d) = dw.upgrade() {
                d.close();
            }
        });
    }

    // Enter inside SearchEntry activates highlighted hit
    {
        let st_weak = Rc::downgrade(&dlg_state);
        search_entry.connect_activate(move |_| {
            if let Some(st) = st_weak.upgrade() {
                activate_selected_hit(&st);
            }
        });
    }

    // Up/Down/Enter capture directly on SearchEntry so focus stays in input while navigating
    {
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let st_weak = Rc::downgrade(&dlg_state);
        key_ctrl.connect_key_pressed(move |_, key, _keycode, _mods| {
            let Some(st) = st_weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Down => {
                    move_list_selection(&st, 1);
                    glib::Propagation::Stop
                }
                gdk::Key::Up => {
                    move_list_selection(&st, -1);
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    activate_selected_hit(&st);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        search_entry.add_controller(key_ctrl);
    }

    // Mouse click or keyboard activation in ListBox
    {
        let st_weak = Rc::downgrade(&dlg_state);
        list_box.connect_row_activated(move |_, row| {
            let Some(st) = st_weak.upgrade() else {
                return;
            };
            let Ok(idx) = usize::try_from(row.index()) else {
                return;
            };
            let target = st.hits.borrow().get(idx).map(|h| (h.cube_mode, h.state_id));
            if let Some((mode, state_id)) = target {
                if let Some(d) = st.dialog_weak.upgrade() {
                    d.close();
                }
                (st.on_select)(mode, state_id);
            }
        });
    }

    let state_keep = Rc::new(RefCell::new(Some(dlg_state)));
    dialog.connect_closed(move |_| {
        state_keep.borrow_mut().take();
    });

    dialog.present(Some(parent.upcast_ref::<gtk4::Window>()));
    search_entry.grab_focus();
}

fn run_live_search(st: &Rc<SearchDialogState>) {
    let query = st.search_entry.text().to_string();
    while let Some(child) = st.list_box.first_child() {
        st.list_box.remove(&child);
    }
    st.hits.borrow_mut().clear();

    if query.trim().is_empty() {
        st.result_stack.set_visible_child_name("hint");
        return;
    }

    let scope_mode = st.scope.get().as_filter_mode();
    let search_res =
        st.app_state
            .borrow()
            .storage
            .search_states_fts(scope_mode, &query, SEARCH_RESULT_LIMIT);

    let hits = match search_res {
        Ok(list) => list,
        Err(err) => {
            st.empty_label.set_text(&err.to_string());
            st.result_stack.set_visible_child_name("empty");
            return;
        }
    };

    if hits.is_empty() {
        st.empty_label.set_text(tr(
            st.locale,
            "未找到匹配的魔方状态",
            "No matching cube cases found",
        ));
        st.result_stack.set_visible_child_name("empty");
        return;
    }

    for hit in &hits {
        let row_widget = build_search_hit_row(hit, &st.palette, st.locale);
        st.list_box.append(&row_widget);
    }
    *st.hits.borrow_mut() = hits;
    st.result_stack.set_visible_child_name("list");

    if let Some(first_row) = st.list_box.row_at_index(0) {
        st.list_box.select_row(Some(&first_row));
    }
}

fn build_search_hit_row(
    hit: &SearchHit,
    palette: &CubeColorPalette,
    locale: AppLocale,
) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    let box_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    box_row.add_css_class("sumo-search-row");

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let mode_pill = gtk4::Label::new(Some(hit.cube_mode.as_str()));
    mode_pill.add_css_class("sumo-pill");
    mode_pill.add_css_class("sumo-pill-accent");
    top.append(&mode_pill);

    let code_pill = gtk4::Label::new(Some(&hit.code));
    code_pill.add_css_class("sumo-pill");
    top.append(&code_pill);

    let title_lbl = gtk4::Label::new(Some(&hit.name));
    title_lbl.add_css_class("heading");
    title_lbl.set_hexpand(true);
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    top.append(&title_lbl);

    if hit.mastered {
        let m_pill = gtk4::Label::new(Some(tr(locale, "✓ 已掌握", "✓ Mastered")));
        m_pill.add_css_class("sumo-pill");
        m_pill.add_css_class("sumo-badge-success");
        top.append(&m_pill);
    }

    box_row.append(&top);

    let subtitle_text = format_hit_subtitle(hit, palette, locale);
    let sub_lbl = gtk4::Label::new(Some(&subtitle_text));
    sub_lbl.add_css_class("sumo-secondary");
    sub_lbl.add_css_class("caption");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    box_row.append(&sub_lbl);

    row.set_child(Some(&box_row));
    row
}

fn move_list_selection(st: &Rc<SearchDialogState>, delta: isize) {
    let len = st.hits.borrow().len();
    if len == 0 {
        return;
    }
    let current = st
        .list_box
        .selected_row()
        .and_then(|r| usize::try_from(r.index()).ok());
    if let Some(next_idx) = next_list_selection_index(current, len, delta) {
        if let Ok(idx_i32) = i32::try_from(next_idx) {
            if let Some(row) = st.list_box.row_at_index(idx_i32) {
                st.list_box.select_row(Some(&row));
                if let Some(bounds) = row.compute_bounds(&st.list_box) {
                    let top = f64::from(bounds.y());
                    let bottom = f64::from(bounds.y() + bounds.height());
                    st.scroll.vadjustment().clamp_page(top, bottom);
                }
            }
        }
    }
}

fn activate_selected_hit(st: &Rc<SearchDialogState>) {
    let idx = st
        .list_box
        .selected_row()
        .and_then(|r| usize::try_from(r.index()).ok())
        .unwrap_or(0);
    let target = st.hits.borrow().get(idx).map(|h| (h.cube_mode, h.state_id));
    if let Some((mode, state_id)) = target {
        if let Some(d) = st.dialog_weak.upgrade() {
            d.close();
        }
        (st.on_select)(mode, state_id);
    }
}
