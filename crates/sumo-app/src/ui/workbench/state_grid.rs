//! Center virtualized case card grid (`gtk4::GridView` + `gio::ListStore` +
//! `gtk4::SignalListItemFactory`) with 24 WCA orientation pills, mastery/keyword filters,
//! 3-tier card scaling, and New Case creation dialog.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::color_scheme::{get_valid_front_colors, wca_color_def};
use sumo_core::legend::svg_generator::{generate_blank_legend_svg, LegendTemplateVariant};
use sumo_core::{
    validate_formula, AppLocale, CubeMode, EntityType, FormulaRecord, GripHand, ImageType,
    StateRecord, WcaColorId,
};

use crate::app_state::{AppState, StateEvent};
use crate::config::CaseCardScale;
use crate::ui::dialogs::{attach_dialog_toast_overlay, render_state_image_texture, show_toast, tr};

/// Mastery status filter mode in the center toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MasteryFilter {
    #[default]
    All,
    Mastered,
    Unmastered,
}

/// Lightweight boxed item stored inside `gio::ListStore` for viewport virtualization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseCardModel {
    pub state_id: i64,
    pub code: String,
    pub name: String,
    pub desc: String,
    pub image: String,
    pub image_type: ImageType,
    pub preset_key: Option<String>,
    pub cube_mode: CubeMode,
    pub primary_formula: String,
    pub mastered: bool,
    pub formula_count: usize,
    pub scale: CaseCardScale,
    pub locale: AppLocale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GridRenderFingerprint {
    mode: CubeMode,
    set_id: Option<i64>,
    mastery_filter: MasteryFilter,
    query: String,
    bottom_color: WcaColorId,
    front_color: WcaColorId,
    scale: CaseCardScale,
    locale: AppLocale,
    library_epoch: u64,
}

/// Center pane hosting the virtualized `GtkGridView` and filtering/palette toolbars.
#[derive(Clone)]
pub struct StateGridPane {
    root: gtk4::Box,
    inner: Rc<StateGridInner>,
}

struct StateGridInner {
    state: AppState,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    list_store: gio::ListStore,
    selection: gtk4::SingleSelection,
    grid_view: gtk4::GridView,
    empty_label: gtk4::Label,
    scrolled: gtk4::ScrolledWindow,
    search_entry: gtk4::SearchEntry,
    add_state_btn: gtk4::Button,
    mastery_buttons: Vec<(MasteryFilter, gtk4::ToggleButton)>,
    scale_buttons: Vec<(CaseCardScale, gtk4::ToggleButton)>,
    wca_buttons: Vec<(WcaColorId, WcaColorId, gtk4::ToggleButton)>,
    wca_active_lbl: gtk4::Label,
    mastery_filter: Cell<MasteryFilter>,
    query_text: RefCell<String>,
    syncing_controls: Cell<bool>,
    syncing_selection: Cell<bool>,
    library_epoch: Cell<u64>,
    last_fingerprint: RefCell<Option<GridRenderFingerprint>>,
}

impl StateGridPane {
    /// Constructs the center virtualized grid pane wired to `state`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
    ) -> Self {
        let cfg = state.config();
        let locale = cfg.locale;

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.add_css_class("sumo-canvas");
        root.set_hexpand(true);
        root.set_vexpand(true);

        // Top toolbar container (top padding clears floating HeaderBar capsules)
        let toolbar = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        toolbar.add_css_class("sumo-grid-toolbar");
        toolbar.set_margin_top(0);
        toolbar.set_margin_bottom(4);
        toolbar.set_margin_start(16);
        toolbar.set_margin_end(16);

        // Row 1a: Search filter + "+ New Case"
        let row1_search = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_width_chars(12);
        search_entry.set_hexpand(true);
        search_entry.set_placeholder_text(Some(tr(
            locale,
            "按编码 / 名称 / 公式过滤当前列表...",
            "Filter current group by code / name / alg...",
        )));
        row1_search.append(&search_entry);

        let add_state_btn = gtk4::Button::with_label(tr(locale, "+ 新增状态", "+ New Case"));
        add_state_btn.add_css_class("sumo-btn-primary");
        row1_search.append(&add_state_btn);
        toolbar.append(&row1_search);

        // Row 1b: Wrappable mastery filter + 3-tier card scale switcher
        let row1_filters = gtk4::FlowBox::new();
        row1_filters.set_selection_mode(gtk4::SelectionMode::None);
        row1_filters.set_homogeneous(false);
        row1_filters.set_min_children_per_line(1);
        row1_filters.set_max_children_per_line(2);
        row1_filters.set_column_spacing(8);
        row1_filters.set_row_spacing(6);

        let mastery_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        mastery_box.add_css_class("sumo-segmented");
        mastery_box.set_halign(gtk4::Align::Start);
        let mastery_defs = [
            (MasteryFilter::All, "common.all"),
            (MasteryFilter::Mastered, "common.mastered"),
            (MasteryFilter::Unmastered, "common.unmastered"),
        ];
        let mut mastery_buttons = Vec::with_capacity(3);
        let mut mastery_head: Option<gtk4::ToggleButton> = None;
        for (filter, key) in mastery_defs {
            let btn = gtk4::ToggleButton::with_label(sumo_core::t(key, locale));
            btn.add_css_class("sumo-seg-btn");
            if let Some(ref head) = mastery_head {
                btn.set_group(Some(head));
            } else {
                mastery_head = Some(btn.clone());
            }
            btn.set_active(filter == MasteryFilter::All);
            mastery_box.append(&btn);
            mastery_buttons.push((filter, btn));
        }
        row1_filters.insert(&mastery_box, -1);

        // 3-tier Card Scale switcher
        let scale_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        scale_box.add_css_class("sumo-segmented");
        scale_box.set_halign(gtk4::Align::Start);
        let scale_defs = [
            (CaseCardScale::Compact, "紧凑", "S"),
            (CaseCardScale::Comfortable, "适中", "M"),
            (CaseCardScale::Large, "大图", "L"),
        ];
        let mut scale_buttons = Vec::with_capacity(3);
        let mut scale_head: Option<gtk4::ToggleButton> = None;
        for (scale, zh, en) in scale_defs {
            let btn = gtk4::ToggleButton::with_label(tr(locale, zh, en));
            btn.add_css_class("sumo-seg-btn");
            if let Some(ref head) = scale_head {
                btn.set_group(Some(head));
            } else {
                scale_head = Some(btn.clone());
            }
            btn.set_active(scale == cfg.case_card_scale);
            scale_box.append(&btn);
            scale_buttons.push((scale, btn));
        }
        row1_filters.insert(&scale_box, -1);
        toolbar.append(&row1_filters);

        // Row 2: 24 WCA bottom/front color orientation pills bar
        let row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let wca_active_lbl = gtk4::Label::new(None);
        wca_active_lbl.add_css_class("sumo-pill");
        wca_active_lbl.set_valign(gtk4::Align::Center);
        row2.append(&wca_active_lbl);

        let wca_flow = gtk4::FlowBox::new();
        wca_flow.set_selection_mode(gtk4::SelectionMode::None);
        wca_flow.set_homogeneous(false);
        wca_flow.set_min_children_per_line(6);
        wca_flow.set_max_children_per_line(24);
        wca_flow.set_column_spacing(3);
        wca_flow.set_row_spacing(3);
        wca_flow.set_hexpand(true);

        let mut wca_buttons = Vec::with_capacity(24);
        let mut wca_head: Option<gtk4::ToggleButton> = None;
        for bottom in WcaColorId::ALL {
            for &front in get_valid_front_colors(bottom) {
                let btn = gtk4::ToggleButton::new();
                btn.add_css_class("sumo-wca-pill");
                btn.set_child(Some(&build_dual_wca_swatch(bottom, front)));
                if let Some(ref head) = wca_head {
                    btn.set_group(Some(head));
                } else {
                    wca_head = Some(btn.clone());
                }
                btn.set_active(bottom == cfg.bottom_color && front == cfg.front_color);
                wca_flow.insert(&btn, -1);
                wca_buttons.push((bottom, front, btn));
            }
        }
        row2.append(&wca_flow);
        toolbar.append(&row2);

        root.append(&toolbar);

        // Virtualized GridView setup
        let list_store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk4::SingleSelection::new(Some(list_store.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);

        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let card = build_card_widget_skeleton();
            list_item.set_child(Some(&card));
        });

        {
            let state_clone = state.clone();
            factory.connect_bind(move |_, obj| {
                let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
                    return;
                };
                let Some(boxed) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let Ok(model) = boxed.try_borrow::<CaseCardModel>() else {
                    return;
                };
                let Some(card) = list_item.child().and_downcast::<gtk4::Box>() else {
                    return;
                };
                bind_card_widget(&card, &model, &state_clone);
            });
        }

        factory.connect_unbind(|_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(card) = list_item.child().and_downcast::<gtk4::Box>() else {
                return;
            };
            unbind_card_widget(&card);
        });

        let grid_view = gtk4::GridView::new(Some(selection.clone()), Some(factory));
        grid_view.add_css_class("sumo-state-grid");
        grid_view.set_min_columns(1);
        grid_view.set_max_columns(6);
        grid_view.set_enable_rubberband(false);
        grid_view.set_single_click_activate(false);

        let scrolled = gtk4::ScrolledWindow::new();
        scrolled.set_vexpand(true);
        scrolled.set_hexpand(true);
        scrolled.set_child(Some(&grid_view));

        let empty_label = gtk4::Label::new(None);
        empty_label.add_css_class("sumo-muted");
        empty_label.set_vexpand(true);
        empty_label.set_valign(gtk4::Align::Center);
        empty_label.set_halign(gtk4::Align::Center);
        empty_label.set_visible(false);

        root.append(&scrolled);
        root.append(&empty_label);

        let inner = Rc::new(StateGridInner {
            state,
            window_weak: window.downgrade(),
            toast_weak: toast_overlay.downgrade(),
            list_store,
            selection: selection.clone(),
            grid_view,
            empty_label,
            scrolled,
            search_entry: search_entry.clone(),
            add_state_btn: add_state_btn.clone(),
            mastery_buttons: mastery_buttons.clone(),
            scale_buttons: scale_buttons.clone(),
            wca_buttons: wca_buttons.clone(),
            wca_active_lbl,
            mastery_filter: Cell::new(MasteryFilter::All),
            query_text: RefCell::new(String::new()),
            syncing_controls: Cell::new(false),
            syncing_selection: Cell::new(false),
            library_epoch: Cell::new(0),
            last_fingerprint: RefCell::new(None),
        });

        // Selection click -> AppState::select_state
        {
            let inner_weak = Rc::downgrade(&inner);
            selection.connect_selected_notify(move |sel| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_selection.get() {
                    return;
                }
                let state_id = sel
                    .selected_item()
                    .and_downcast::<glib::BoxedAnyObject>()
                    .and_then(|boxed| boxed.try_borrow::<CaseCardModel>().ok().map(|m| m.state_id));
                if let Some(sid) = state_id {
                    if inner_ref.state.borrow().selected_state_id != Some(sid) {
                        inner_ref.state.select_state(Some(sid));
                    }
                } else if let Some(prev_sid) = inner_ref.state.borrow().selected_state_id {
                    if find_state_position(&inner_ref.list_store, prev_sid).is_some() {
                        sync_grid_selection(&inner_ref, Some(prev_sid));
                    }
                }
            });
        }

        // Mastery filter buttons
        for (filter, btn) in mastery_buttons {
            let inner_weak = Rc::downgrade(&inner);
            btn.connect_toggled(move |toggle| {
                if !toggle.is_active() {
                    return;
                }
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_controls.get() {
                    return;
                }
                inner_ref.mastery_filter.set(filter);
                refresh_grid(&inner_ref, false);
            });
        }

        // Keyword search filter
        {
            let inner_weak = Rc::downgrade(&inner);
            search_entry.connect_search_changed(move |entry| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_controls.get() {
                    return;
                }
                *inner_ref.query_text.borrow_mut() = entry.text().trim().to_string();
                refresh_grid(&inner_ref, false);
            });
        }

        // Card scale switcher
        for (scale, btn) in scale_buttons {
            let inner_weak = Rc::downgrade(&inner);
            btn.connect_toggled(move |toggle| {
                if !toggle.is_active() {
                    return;
                }
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_controls.get() {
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
            });
        }

        // 24 WCA bottom/front palette pills
        for (bottom, front, btn) in wca_buttons {
            let inner_weak = Rc::downgrade(&inner);
            btn.connect_toggled(move |toggle| {
                if !toggle.is_active() {
                    return;
                }
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                if inner_ref.syncing_controls.get() {
                    return;
                }
                {
                    let mut guard = inner_ref.state.borrow_mut();
                    if guard.config.bottom_color == bottom && guard.config.front_color == front {
                        return;
                    }
                    guard.config.bottom_color = bottom;
                    guard.config.front_color = front;
                    guard.config.sanitize_colors();
                }
                inner_ref.state.save_config();
                inner_ref.state.notify(StateEvent::ConfigChanged);
            });
        }

        // "+ New Case" button
        {
            let inner_weak = Rc::downgrade(&inner);
            add_state_btn.connect_clicked(move |_| {
                if let Some(inner_ref) = inner_weak.upgrade() {
                    present_add_state_dialog(&inner_ref);
                }
            });
        }

        let pane = Self { root, inner };
        pane.refresh(true);
        pane
    }

    /// Returns the root widget of the center grid pane.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Refreshes the virtualized `GridView` items and toolbar controls.
    pub fn refresh(&self, force_reload: bool) {
        if force_reload {
            self.inner
                .library_epoch
                .set(self.inner.library_epoch.get().wrapping_add(1));
        }
        refresh_grid(&self.inner, force_reload);
    }

    /// Clears active keyword/mastery filters when jumping directly to a case so it is visible,
    /// then scrolls the `GridView` to `state_id`.
    pub fn reveal_and_scroll_to(&self, state_id: i64) {
        self.inner.syncing_controls.set(true);
        self.inner.mastery_filter.set(MasteryFilter::All);
        *self.inner.query_text.borrow_mut() = String::new();
        self.inner.search_entry.set_text("");
        for (filter, btn) in &self.inner.mastery_buttons {
            btn.set_active(*filter == MasteryFilter::All);
        }
        self.inner.syncing_controls.set(false);

        refresh_grid(&self.inner, true);
        scroll_to_state_in_grid(&self.inner, state_id);
    }
}

fn refresh_grid(inner: &Rc<StateGridInner>, force_reload: bool) {
    let (cfg, current_mode, selected_set_id, selected_state_id) = {
        let guard = inner.state.borrow();
        (
            guard.config.clone(),
            guard.current_mode,
            guard.selected_set_id,
            guard.selected_state_id,
        )
    };
    let locale = cfg.locale;
    let query = inner.query_text.borrow().clone();
    let mastery_filter = inner.mastery_filter.get();

    // Update toolbar controls text & state
    inner.syncing_controls.set(true);
    for (filter, btn) in &inner.mastery_buttons {
        let key = match filter {
            MasteryFilter::All => "common.all",
            MasteryFilter::Mastered => "common.mastered",
            MasteryFilter::Unmastered => "common.unmastered",
        };
        btn.set_label(sumo_core::t(key, locale));
        btn.set_active(*filter == mastery_filter);
    }
    for (scale, btn) in &inner.scale_buttons {
        let label = match scale {
            CaseCardScale::Compact => tr(locale, "紧凑", "S"),
            CaseCardScale::Comfortable => tr(locale, "适中", "M"),
            CaseCardScale::Large => tr(locale, "大图", "L"),
        };
        btn.set_label(label);
        btn.set_active(*scale == cfg.case_card_scale);
    }
    for &(bottom, front, ref btn) in &inner.wca_buttons {
        btn.set_active(bottom == cfg.bottom_color && front == cfg.front_color);
        btn.set_tooltip_text(Some(&format_wca_tooltip(bottom, front, locale)));
    }
    inner.wca_active_lbl.set_text(&format_wca_pill_label(
        cfg.bottom_color,
        cfg.front_color,
        locale,
    ));
    inner.search_entry.set_placeholder_text(Some(tr(
        locale,
        "按编码 / 名称 / 公式过滤当前列表...",
        "Filter current group by code / name / alg...",
    )));
    inner
        .add_state_btn
        .set_label(tr(locale, "+ 新增状态", "+ New Case"));
    inner.add_state_btn.set_sensitive(selected_set_id.is_some());
    inner.syncing_controls.set(false);

    let fp = GridRenderFingerprint {
        mode: current_mode,
        set_id: selected_set_id,
        mastery_filter,
        query: query.clone(),
        bottom_color: cfg.bottom_color,
        front_color: cfg.front_color,
        scale: cfg.case_card_scale,
        locale,
        library_epoch: inner.library_epoch.get(),
    };

    let needs_rebuild = force_reload || inner.last_fingerprint.borrow().as_ref() != Some(&fp);

    if needs_rebuild {
        *inner.last_fingerprint.borrow_mut() = Some(fp);

        let models = build_filtered_models(
            &inner.state,
            selected_set_id,
            mastery_filter,
            &query,
            cfg.case_card_scale,
            locale,
        );

        let boxed_items: Vec<glib::Object> = models
            .into_iter()
            .map(|m| glib::BoxedAnyObject::new(m).upcast::<glib::Object>())
            .collect();

        let is_empty = boxed_items.is_empty();
        inner.syncing_selection.set(true);
        inner
            .list_store
            .splice(0, inner.list_store.n_items(), &boxed_items);
        inner.syncing_selection.set(false);

        if is_empty {
            inner.empty_label.set_text(if selected_set_id.is_none() {
                tr(
                    locale,
                    "请先在左侧选择或创建一个模块与状态集",
                    "Select or create a method and group on the left",
                )
            } else {
                tr(
                    locale,
                    "当前筛选条件下没有匹配的状态",
                    "No cases match the current filter",
                )
            });
            inner.scrolled.set_visible(false);
            inner.empty_label.set_visible(true);
        } else {
            inner.empty_label.set_visible(false);
            inner.scrolled.set_visible(true);
        }
    }

    // Sync SingleSelection with AppState.selected_state_id without emitting redundant select_state
    sync_grid_selection(inner, selected_state_id);
}

fn sync_grid_selection(inner: &StateGridInner, selected_state_id: Option<i64>) {
    let target_pos = selected_state_id.and_then(|sid| find_state_position(&inner.list_store, sid));

    inner.syncing_selection.set(true);
    match target_pos {
        Some(pos) => {
            if inner.selection.selected() != pos {
                inner.selection.set_selected(pos);
            }
        }
        None => {
            if inner.selection.selected() != gtk4::INVALID_LIST_POSITION {
                inner.selection.unselect_all();
            }
        }
    }
    inner.syncing_selection.set(false);
}

fn scroll_to_state_in_grid(inner: &StateGridInner, state_id: i64) {
    if let Some(pos) = find_state_position(&inner.list_store, state_id) {
        inner
            .grid_view
            .scroll_to(pos, gtk4::ListScrollFlags::NONE, None);
    }
}

fn find_state_position(store: &gio::ListStore, state_id: i64) -> Option<u32> {
    let n = store.n_items();
    for idx in 0..n {
        if let Some(obj) = store.item(idx).and_downcast::<glib::BoxedAnyObject>() {
            if let Ok(model) = obj.try_borrow::<CaseCardModel>() {
                if model.state_id == state_id {
                    return Some(idx);
                }
            }
        }
    }
    None
}

fn build_filtered_models(
    state: &AppState,
    selected_set_id: Option<i64>,
    mastery_filter: MasteryFilter,
    query: &str,
    scale: CaseCardScale,
    locale: AppLocale,
) -> Vec<CaseCardModel> {
    let Some(set_id) = selected_set_id else {
        return Vec::new();
    };
    let guard = state.borrow();
    let states = guard.storage.list_states_in_set(set_id).unwrap_or_default();
    let needle = query.trim().to_ascii_lowercase();

    let mut out = Vec::with_capacity(states.len());
    for st in states {
        let Some(state_id) = st.id else {
            continue;
        };
        let formulas = guard
            .storage
            .list_formulas_for_state(state_id)
            .unwrap_or_default();
        let mastered = formulas.iter().any(|f| !f.is_scramble && f.mastered);

        match mastery_filter {
            MasteryFilter::All => {}
            MasteryFilter::Mastered if !mastered => continue,
            MasteryFilter::Unmastered if mastered => continue,
            _ => {}
        }

        let primary_formula = formulas
            .iter()
            .find(|f| !f.is_scramble)
            .or_else(|| formulas.first())
            .map(|f| {
                if f.formatted.trim().is_empty() {
                    f.content.clone()
                } else {
                    f.formatted.clone()
                }
            })
            .unwrap_or_default();

        if !needle.is_empty() {
            let in_code = st.code.to_ascii_lowercase().contains(&needle);
            let in_name = st.name.to_ascii_lowercase().contains(&needle);
            let in_desc = st.desc.to_ascii_lowercase().contains(&needle);
            let in_formulas = formulas.iter().any(|f| {
                f.content.to_ascii_lowercase().contains(&needle)
                    || f.formatted.to_ascii_lowercase().contains(&needle)
                    || f.remark.to_ascii_lowercase().contains(&needle)
            });
            if !(in_code || in_name || in_desc || in_formulas) {
                continue;
            }
        }

        out.push(CaseCardModel {
            state_id,
            code: st.code,
            name: st.name,
            desc: st.desc,
            image: st.image,
            image_type: st.image_type,
            preset_key: st.preset_key,
            cube_mode: st.cube_mode,
            primary_formula,
            mastered,
            formula_count: formulas.len(),
            scale,
            locale,
        });
    }

    out
}

/// Builds the reusable card widget tree once inside `SignalListItemFactory::setup`.
fn build_card_widget_skeleton() -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    card.add_css_class("sumo-card");
    card.add_css_class("sumo-card-comfortable");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let code_lbl = gtk4::Label::new(None);
    code_lbl.add_css_class("sumo-pill");
    code_lbl.add_css_class("sumo-card-code");
    code_lbl.set_single_line_mode(true);
    code_lbl.set_halign(gtk4::Align::Start);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let mastered_lbl = gtk4::Label::new(None);
    mastered_lbl.add_css_class("sumo-pill");
    mastered_lbl.add_css_class("sumo-badge-success");
    mastered_lbl.set_single_line_mode(true);
    mastered_lbl.set_halign(gtk4::Align::End);

    top_row.append(&code_lbl);
    top_row.append(&spacer);
    top_row.append(&mastered_lbl);

    let picture = gtk4::Picture::new();
    picture.add_css_class("sumo-card-legend");
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk4::ContentFit::Contain);
    picture.set_halign(gtk4::Align::Center);
    picture.set_size_request(92, 92);

    let title_lbl = gtk4::Label::new(None);
    title_lbl.add_css_class("sumo-card-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_lbl.set_lines(2);
    title_lbl.set_wrap(true);
    title_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);

    let formula_lbl = gtk4::Label::new(None);
    formula_lbl.add_css_class("sumo-formula-strip");
    formula_lbl.set_xalign(0.0);
    formula_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    formula_lbl.set_single_line_mode(true);

    let meta_lbl = gtk4::Label::new(None);
    meta_lbl.add_css_class("sumo-muted");
    meta_lbl.add_css_class("caption");
    meta_lbl.set_xalign(0.0);

    card.append(&top_row);
    card.append(&picture);
    card.append(&title_lbl);
    card.append(&formula_lbl);
    card.append(&meta_lbl);

    card
}

fn card_children(
    card: &gtk4::Box,
) -> Option<(
    gtk4::Label,
    gtk4::Label,
    gtk4::Picture,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
)> {
    let top_row = card.first_child()?.downcast::<gtk4::Box>().ok()?;
    let code_lbl = top_row.first_child()?.downcast::<gtk4::Label>().ok()?;
    let spacer = code_lbl.next_sibling()?;
    let mastered_lbl = spacer.next_sibling()?.downcast::<gtk4::Label>().ok()?;

    let picture = top_row.next_sibling()?.downcast::<gtk4::Picture>().ok()?;
    let title_lbl = picture.next_sibling()?.downcast::<gtk4::Label>().ok()?;
    let formula_lbl = title_lbl.next_sibling()?.downcast::<gtk4::Label>().ok()?;
    let meta_lbl = formula_lbl.next_sibling()?.downcast::<gtk4::Label>().ok()?;
    Some((
        code_lbl,
        mastered_lbl,
        picture,
        title_lbl,
        formula_lbl,
        meta_lbl,
    ))
}

fn bind_card_widget(card: &gtk4::Box, model: &CaseCardModel, state: &AppState) {
    let Some((code_lbl, mastered_lbl, picture, title_lbl, formula_lbl, meta_lbl)) =
        card_children(card)
    else {
        return;
    };

    card.remove_css_class("sumo-card-compact");
    card.remove_css_class("sumo-card-comfortable");
    card.remove_css_class("sumo-card-large");
    let (scale_class, img_px, card_w) = match model.scale {
        CaseCardScale::Compact => ("sumo-card-compact", 68, 178),
        CaseCardScale::Comfortable => ("sumo-card-comfortable", 92, 212),
        CaseCardScale::Large => ("sumo-card-large", 122, 256),
    };
    card.add_css_class(scale_class);
    card.set_size_request(card_w, -1);

    code_lbl.set_text(&model.code);
    if model.mastered {
        mastered_lbl.set_text(tr(model.locale, "✓ 已掌握", "✓ Mastered"));
        mastered_lbl.set_visible(true);
    } else {
        mastered_lbl.set_visible(false);
    }

    picture.set_size_request(img_px, img_px);
    let palette = state.palette();
    let tex = render_state_image_texture(
        state,
        &model.image,
        model.image_type,
        model.cube_mode,
        &palette,
        img_px,
    );
    picture.set_paintable(tex.as_ref());

    title_lbl.set_text(&model.name);
    if model.primary_formula.is_empty() {
        formula_lbl.set_text(tr(model.locale, "暂无公式", "No algorithm yet"));
    } else {
        formula_lbl.set_text(&model.primary_formula);
    }

    let meta_text = match model.locale {
        AppLocale::ZhCn => format!("{} 条公式 · {}", model.formula_count, model.cube_mode),
        AppLocale::EnUs => format!("{} alg(s) · {}", model.formula_count, model.cube_mode),
    };
    meta_lbl.set_text(&meta_text);
}

fn unbind_card_widget(card: &gtk4::Box) {
    if let Some((_, _, picture, _, _, _)) = card_children(card) {
        picture.set_paintable(gdk::Paintable::NONE);
    }
}

fn present_add_state_dialog(inner: &Rc<StateGridInner>) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let (locale, current_mode, selected_module_id, selected_set_id) = {
        let guard = inner.state.borrow();
        (
            guard.config.locale,
            guard.current_mode,
            guard.selected_module_id,
            guard.selected_set_id,
        )
    };
    let Some(active_set_id) = selected_set_id else {
        show_toast(
            &inner.toast_weak,
            tr(locale, "请先选择状态集", "Select a group first"),
        );
        return;
    };

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(locale, "新增魔方状态", "New Cube Case"));
    dialog.set_content_width(440);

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

    let code_entry = gtk4::Entry::new();
    code_entry.set_placeholder_text(Some(tr(
        locale,
        "状态编码（如 CUSTOM-01，留空同名称）",
        "Case code (e.g. CUSTOM-01, optional)",
    )));

    let name_entry = gtk4::Entry::new();
    name_entry.set_placeholder_text(Some(tr(locale, "状态名称（必填）", "Case name (required)")));

    let desc_entry = gtk4::Entry::new();
    desc_entry.set_placeholder_text(Some(tr(
        locale,
        "特征描述（可选）",
        "Recognition description (optional)",
    )));

    let formula_entry = gtk4::Entry::new();
    formula_entry.add_css_class("sumo-formula-strip");
    formula_entry.set_placeholder_text(Some(tr(
        locale,
        "初始公式（可选，例如 R U R' U'）",
        "Initial algorithm (optional, e.g. R U R' U')",
    )));

    let hint_lbl = gtk4::Label::new(Some(tr(
        locale,
        "创建后可在右侧「编辑图例」绘制专属魔方贴纸图例。",
        "You can paint a custom sticker legend later via \"Edit Legend\" on the right.",
    )));
    hint_lbl.add_css_class("sumo-muted");
    hint_lbl.set_wrap(true);
    hint_lbl.set_xalign(0.0);

    body.append(&code_entry);
    body.append(&name_entry);
    body.append(&desc_entry);
    body.append(&formula_entry);
    body.append(&hint_lbl);
    toolbar.set_content(Some(&body));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    {
        let inner_weak = Rc::downgrade(inner);
        let dw = dialog.downgrade();
        let code_w = code_entry.downgrade();
        let name_w = name_entry.downgrade();
        let desc_w = desc_entry.downgrade();
        let formula_w = formula_entry.downgrade();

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
                    tr(locale, "状态名称不能为空", "Case name cannot be empty"),
                );
                return;
            }
            let code = code_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let desc = desc_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let formula_raw = formula_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();

            let validated_formula = if formula_raw.trim().is_empty() {
                None
            } else {
                match validate_formula(&formula_raw, current_mode) {
                    Ok(v) => Some(v.formatted),
                    Err(err) => {
                        show_toast(&dialog_toast_weak, &err.to_string());
                        return;
                    }
                }
            };

            let blank_svg = generate_blank_legend_svg(current_mode, LegendTemplateVariant::FullNet);
            let res: Result<i64, String> = {
                let mut guard = inner_ref.state.borrow_mut();
                let mut target_sets = vec![active_set_id];
                if let Some(mod_id) = selected_module_id {
                    if let Ok(sets) = guard.storage.list_sets(mod_id) {
                        if let Some(all_id) = sets
                            .iter()
                            .find(|s| s.entity_type == EntityType::BuiltIn || s.name == "全部状态")
                            .and_then(|s| s.id)
                        {
                            if !target_sets.contains(&all_id) {
                                target_sets.push(all_id);
                            }
                        }
                    }
                }

                let state_rec = StateRecord {
                    id: None,
                    code: code.trim().to_string(),
                    name: name.trim().to_string(),
                    desc: desc.trim().to_string(),
                    image: blank_svg,
                    image_type: ImageType::Svg,
                    cube_mode: current_mode,
                    preset_key: None,
                    create_time: String::new(),
                };
                match guard.storage.add_state(&state_rec, &target_sets) {
                    Ok(state_id) => {
                        let add_f_res = if let Some(formatted) = validated_formula {
                            let f_rec = FormulaRecord {
                                id: None,
                                state_id,
                                content: formatted.clone(),
                                formatted,
                                hand: GripHand::Middle,
                                remark: String::new(),
                                mastered: false,
                                is_scramble: false,
                                sort: 0,
                                cube_mode: current_mode,
                                create_time: String::new(),
                            };
                            guard
                                .storage
                                .add_formula(&f_rec)
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        } else {
                            Ok(())
                        };
                        match add_f_res {
                            Ok(()) => {
                                guard.selected_state_id = Some(state_id);
                                Ok(state_id)
                            }
                            Err(msg) => Err(msg),
                        }
                    }
                    Err(e) => Err(e.to_string()),
                }
            };

            match res {
                Ok(_) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                    inner_ref.state.notify(StateEvent::SelectionChanged);
                    show_toast(
                        &inner_ref.toast_weak,
                        tr(locale, "已创建新状态", "New case created"),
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

fn build_dual_wca_swatch(bottom: WcaColorId, front: WcaColorId) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(18);
    area.set_content_height(18);
    let b_rgb = wca_color_def(bottom).rgb;
    let f_rgb = wca_color_def(front).rgb;

    area.set_draw_func(move |_, cr, width, height| {
        let w = f64::from(width);
        let h = f64::from(height);
        let r = (w.min(h) * 0.5) - 1.0;
        if r <= 0.0 {
            return;
        }
        let cx = w * 0.5;
        let cy = h * 0.5;

        // Clip to circle
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        cr.clip();

        // Bottom color (full base)
        cr.set_source_rgb(
            f64::from(b_rgb[0]) / 255.0,
            f64::from(b_rgb[1]) / 255.0,
            f64::from(b_rgb[2]) / 255.0,
        );
        let _ = cr.paint();

        // Front color (lower-right diagonal half)
        cr.move_to(w, 0.0);
        cr.line_to(w, h);
        cr.line_to(0.0, h);
        cr.close_path();
        cr.set_source_rgb(
            f64::from(f_rgb[0]) / 255.0,
            f64::from(f_rgb[1]) / 255.0,
            f64::from(f_rgb[2]) / 255.0,
        );
        let _ = cr.fill();
    });
    area
}

fn format_wca_tooltip(bottom: WcaColorId, front: WcaColorId, locale: AppLocale) -> String {
    let b = wca_color_def(bottom);
    let f = wca_color_def(front);
    let is_default = bottom == WcaColorId::White && front == WcaColorId::Green;
    match locale {
        AppLocale::ZhCn => {
            if is_default {
                format!("{}底 · {}前（WCA 默认）", b.zh, f.zh)
            } else {
                format!("{}底 · {}前", b.zh, f.zh)
            }
        }
        AppLocale::EnUs => {
            if is_default {
                format!("{} Bottom · {} Front (Default)", b.en, f.en)
            } else {
                format!("{} Bottom · {} Front", b.en, f.en)
            }
        }
    }
}

fn format_wca_pill_label(bottom: WcaColorId, front: WcaColorId, locale: AppLocale) -> String {
    let b = wca_color_def(bottom);
    let f = wca_color_def(front);
    match locale {
        AppLocale::ZhCn => format!("底: {} · 前: {}", b.zh, f.zh),
        AppLocale::EnUs => format!("B: {} · F: {}", b.en, f.en),
    }
}
