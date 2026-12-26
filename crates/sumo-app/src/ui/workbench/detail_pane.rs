//! Right workbench detail pane: case header, stage mask badge, 2D legend + "Edit Legend" hook,
//! persistent 3D MagLev viewport slot, set-membership actions, and formula cards with
//! transform previews (`Inverse` / `Mirror L↔R` / `Rotate Y`) and move SVG strips.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::color_scheme::{remap_color_terms_in_text, CubeColorPalette};
use sumo_core::cube::stage_mask::{
    get_stage_goal_meta, resolve_stage_mask_for_case, CubeStageMask,
};
use sumo_core::{
    invert_formula, mirror_formula_lr, rotate_formula_y, validate_formula, AppLocale, CubeMode,
    EntityType, FormulaRecord, GripHand, LetterImageRecord, StateRecord,
};

use crate::app_state::{AppState, StateEvent};
use crate::move_assets::render_move_icon_texture;
use crate::ui::cube3d_widget::select_primary_formula_record;
use crate::ui::dialogs::{
    attach_dialog_toast_overlay, clear_box_children, present_destructive_confirm,
    render_state_image_texture, show_toast, tr,
};
use crate::ui::formula_editor::present_formula_editor;

/// Returns the primary formula ID matching [`crate::ui::cube3d_widget::select_primary_formula`]
/// (first non-scramble formula, falling back to the first formula only if all are scrambles).
pub fn select_primary_formula_id(formulas: &[FormulaRecord]) -> Option<i64> {
    select_primary_formula_record(formulas).and_then(|f| f.id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FormulaTransformPreview {
    #[default]
    Original,
    Inverse,
    MirrorLr,
    RotateY(u8), // 1, 2, 3 quarter turns
}

/// Right detail pane of the 3-pane workbench.
#[derive(Clone)]
pub struct DetailPane {
    root: gtk4::Box,
    inner: Rc<DetailInner>,
}

type LegendPainterCallback = Rc<dyn Fn(i64)>;
type FormulaPreviewCallback = Rc<dyn Fn(CubeMode, String, CubeColorPalette, CubeStageMask)>;

struct DetailInner {
    state: AppState,
    window_weak: glib::WeakRef<adw::ApplicationWindow>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    cube3d_slot: gtk4::Box,
    cube3d_attached: Cell<bool>,
    scroll_body: gtk4::Box,
    empty_status: gtk4::Label,
    last_state_id: Cell<Option<i64>>,
    previews: RefCell<HashMap<i64, FormulaTransformPreview>>,
    on_open_legend_painter: RefCell<Option<LegendPainterCallback>>,
    on_preview_formula: RefCell<Option<FormulaPreviewCallback>>,
}

impl DetailPane {
    /// Builds the right detail pane wired to `state`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
    ) -> Self {
        let locale = state.config().locale;

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.add_css_class("sumo-canvas");
        root.add_css_class("sumo-detail-pane");
        root.set_size_request(356, -1);
        root.set_vexpand(true);

        // Persistent 3D slot at top of detail pane (kept intact across refreshes)
        let cube3d_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        cube3d_slot.add_css_class("sumo-cube3d-slot");
        cube3d_slot.set_overflow(gtk4::Overflow::Hidden);
        cube3d_slot.set_size_request(-1, 260);
        cube3d_slot.set_margin_top(0);
        cube3d_slot.set_margin_bottom(12);
        cube3d_slot.set_margin_start(12);
        cube3d_slot.set_margin_end(16);

        let slot_placeholder = gtk4::Label::new(Some(tr(
            locale,
            "3D 磁悬浮视口槽位（等待渲染器挂载）",
            "3D MagLev Viewport Slot",
        )));
        slot_placeholder.add_css_class("sumo-muted");
        slot_placeholder.set_vexpand(true);
        slot_placeholder.set_valign(gtk4::Align::Center);
        slot_placeholder.set_halign(gtk4::Align::Center);
        cube3d_slot.append(&slot_placeholder);

        root.append(&cube3d_slot);

        let scroll = gtk4::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

        let scroll_body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        scroll_body.set_margin_top(2);
        scroll_body.set_margin_bottom(20);
        scroll_body.set_margin_start(12);
        scroll_body.set_margin_end(16);

        let empty_status = gtk4::Label::new(Some(tr(
            locale,
            "请在中间卡片区选择一个魔方状态",
            "Select a cube case from the center grid",
        )));
        empty_status.add_css_class("sumo-muted");
        empty_status.set_vexpand(true);
        empty_status.set_valign(gtk4::Align::Center);
        empty_status.set_halign(gtk4::Align::Center);

        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        container.append(&empty_status);
        container.append(&scroll_body);
        scroll.set_child(Some(&container));
        root.append(&scroll);

        let inner = Rc::new(DetailInner {
            state,
            window_weak: window.downgrade(),
            toast_weak: toast_overlay.downgrade(),
            cube3d_slot,
            cube3d_attached: Cell::new(false),
            scroll_body,
            empty_status,
            last_state_id: Cell::new(None),
            previews: RefCell::new(HashMap::new()),
            on_open_legend_painter: RefCell::new(None),
            on_preview_formula: RefCell::new(None),
        });

        let pane = Self { root, inner };
        pane.refresh();
        pane
    }

    /// Returns the root widget of the detail pane.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Mounts Task 5's `Cube3dWidget` into the dedicated 3D viewport slot.
    pub fn attach_cube3d_slot(&self, widget: &gtk4::Widget) {
        clear_box_children(&self.inner.cube3d_slot);
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        self.inner.cube3d_slot.append(widget);
        self.inner.cube3d_attached.set(true);
    }

    /// Registers the callback invoked when the user clicks "编辑图例" / "Edit Legend".
    pub fn set_on_open_legend_painter(&self, cb: Rc<dyn Fn(i64)>) {
        self.inner.on_open_legend_painter.borrow_mut().replace(cb);
    }

    /// Registers a callback invoked when the user clicks "3D" or toggles a formula transform preview.
    pub fn set_on_preview_formula(
        &self,
        cb: Rc<dyn Fn(CubeMode, String, CubeColorPalette, CubeStageMask)>,
    ) {
        self.inner.on_preview_formula.borrow_mut().replace(cb);
    }

    /// Rebinds all detail pane content for the currently selected state.
    pub fn refresh(&self) {
        refresh_detail(&self.inner);
    }
}

fn refresh_detail(inner: &Rc<DetailInner>) {
    let (
        locale,
        palette,
        selected_state_id,
        selected_set,
        module_name,
        case_record,
        formulas,
        letter_overrides,
    ) = {
        let guard = inner.state.borrow();
        let locale = guard.config.locale;
        let palette = sumo_core::cube::color_scheme::build_color_palette(
            guard.config.bottom_color,
            Some(guard.config.front_color),
        );
        let selected_state_id = guard.selected_state_id;
        let module_name = guard.selected_module_id.and_then(|mid| {
            guard
                .storage
                .list_modules(guard.current_mode)
                .ok()
                .and_then(|mods| mods.into_iter().find(|m| m.id == Some(mid)).map(|m| m.name))
        });
        let selected_set = guard.selected_module_id.and_then(|mid| {
            let sid = guard.selected_set_id?;
            guard
                .storage
                .list_sets(mid)
                .ok()
                .and_then(|sets| sets.into_iter().find(|s| s.id == Some(sid)))
        });

        let case_record =
            selected_state_id.and_then(|id| guard.storage.get_state(id).ok().flatten());
        let formulas = selected_state_id
            .and_then(|id| guard.storage.list_formulas_for_state(id).ok())
            .unwrap_or_default();
        let letter_overrides = case_record
            .as_ref()
            .and_then(|st| guard.storage.list_letter_images(Some(st.cube_mode)).ok())
            .unwrap_or_default();

        (
            locale,
            palette,
            selected_state_id,
            selected_set,
            module_name,
            case_record,
            formulas,
            letter_overrides,
        )
    };

    if !inner.cube3d_attached.get() {
        if let Some(lbl) = inner
            .cube3d_slot
            .first_child()
            .and_downcast::<gtk4::Label>()
        {
            lbl.set_text(tr(
                locale,
                "3D 磁悬浮视口槽位（等待渲染器挂载）",
                "3D MagLev Viewport Slot",
            ));
        }
    }

    clear_box_children(&inner.scroll_body);

    if inner.last_state_id.get() != selected_state_id {
        inner.last_state_id.set(selected_state_id);
        inner.previews.borrow_mut().clear();
    }

    let (Some(state_id), Some(st)) = (selected_state_id, case_record) else {
        inner.empty_status.set_text(tr(
            locale,
            "请在中间卡片区选择一个魔方状态",
            "Select a cube case from the center grid",
        ));
        inner.empty_status.set_visible(true);
        inner.scroll_body.set_visible(false);
        return;
    };

    inner.empty_status.set_visible(false);
    inner.scroll_body.set_visible(true);

    let is_case_mastered = formulas.iter().any(|f| !f.is_scramble && f.mastered);
    let stage = resolve_stage_mask_for_case(
        Some(&st.code),
        st.preset_key.as_deref(),
        module_name.as_deref(),
        st.cube_mode,
    );
    let stage_meta = get_stage_goal_meta(stage);

    // 1. Header card (title, code, mastery, stage badge, edit case, framed 2D legend + "Edit Legend")
    let header_card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    header_card.add_css_class("sumo-card");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let legend_pic = gtk4::Picture::new();
    legend_pic.set_size_request(76, 76);
    legend_pic.set_can_shrink(true);
    legend_pic.set_content_fit(gtk4::ContentFit::Contain);
    let legend_tex = render_state_image_texture(
        &inner.state,
        &st.image,
        st.image_type,
        st.cube_mode,
        &palette,
        96,
    );
    legend_pic.set_paintable(legend_tex.as_ref());

    let legend_well = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    legend_well.add_css_class("sumo-legend-well");
    legend_well.set_halign(gtk4::Align::Center);
    legend_well.append(&legend_pic);

    let legend_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    legend_col.set_valign(gtk4::Align::Start);
    legend_col.set_halign(gtk4::Align::Center);
    legend_col.append(&legend_well);

    let edit_legend_btn = gtk4::Button::with_label(tr(locale, "编辑图例", "Edit Legend"));
    edit_legend_btn.add_css_class("sumo-btn-ghost");
    edit_legend_btn.add_css_class("sumo-mini-btn");
    edit_legend_btn.set_halign(gtk4::Align::Center);
    {
        let inner_weak = Rc::downgrade(inner);
        edit_legend_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let cb_opt = inner_ref.on_open_legend_painter.borrow().clone();
            if let Some(cb) = cb_opt {
                cb(state_id);
            } else {
                show_toast(
                    &inner_ref.toast_weak,
                    tr(
                        locale,
                        "图例画板将在渲染模块挂载后启用",
                        "Legend painter available once 3D/painter hooks are mounted",
                    ),
                );
            }
        });
    }
    legend_col.append(&edit_legend_btn);
    top_row.append(&legend_col);

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    info_col.set_hexpand(true);

    let badges_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let badges_flow = gtk4::FlowBox::new();
    badges_flow.set_selection_mode(gtk4::SelectionMode::None);
    badges_flow.set_homogeneous(false);
    badges_flow.set_min_children_per_line(1);
    badges_flow.set_max_children_per_line(3);
    badges_flow.set_column_spacing(6);
    badges_flow.set_row_spacing(4);
    badges_flow.set_hexpand(true);

    let code_pill = gtk4::Label::new(Some(&st.code));
    code_pill.add_css_class("sumo-pill");
    badges_flow.insert(&code_pill, -1);

    let stage_pill = gtk4::Label::new(Some(if locale == AppLocale::EnUs {
        stage_meta.short_en
    } else {
        stage_meta.short_zh
    }));
    stage_pill.add_css_class("sumo-pill");
    stage_pill.add_css_class("sumo-pill-accent");
    stage_pill.set_tooltip_text(Some(if locale == AppLocale::EnUs {
        stage_meta.en
    } else {
        stage_meta.zh
    }));
    badges_flow.insert(&stage_pill, -1);

    let mastery_pill = gtk4::Label::new(Some(if is_case_mastered {
        tr(locale, "✓ 已掌握", "✓ Mastered")
    } else {
        tr(locale, "学习中", "Learning")
    }));
    mastery_pill.add_css_class("sumo-pill");
    if is_case_mastered {
        mastery_pill.add_css_class("sumo-badge-success");
    }
    badges_flow.insert(&mastery_pill, -1);
    badges_row.append(&badges_flow);

    let edit_case_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit_case_btn.add_css_class("flat");
    edit_case_btn.set_valign(gtk4::Align::Start);
    edit_case_btn.set_tooltip_text(Some(tr(locale, "编辑状态信息", "Edit Case Info")));
    {
        let inner_weak = Rc::downgrade(inner);
        let st_clone = st.clone();
        edit_case_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                present_edit_case_dialog(&inner_ref, st_clone.clone());
            }
        });
    }
    badges_row.append(&edit_case_btn);
    info_col.append(&badges_row);

    let title_lbl = gtk4::Label::new(Some(&st.name));
    title_lbl.add_css_class("title-4");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    title_lbl.set_selectable(true);
    info_col.append(&title_lbl);

    let remapped_desc = remap_color_terms_in_text(&st.desc, &palette, locale);
    if !remapped_desc.trim().is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&remapped_desc));
        desc_lbl.add_css_class("sumo-secondary");
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_wrap(true);
        desc_lbl.set_selectable(true);
        info_col.append(&desc_lbl);
    }

    top_row.append(&info_col);
    header_card.append(&top_row);

    // Case action bar: Add Formula, Add to Custom Set, Remove from Current Set, Delete Permanently
    let action_flow = gtk4::FlowBox::new();
    action_flow.set_selection_mode(gtk4::SelectionMode::None);
    action_flow.set_homogeneous(false);
    action_flow.set_min_children_per_line(2);
    action_flow.set_max_children_per_line(4);
    action_flow.set_column_spacing(6);
    action_flow.set_row_spacing(6);

    let add_formula_btn = gtk4::Button::with_label(tr(locale, "+ 添加公式", "+ Add Alg"));
    add_formula_btn.add_css_class("sumo-btn-primary");
    {
        let inner_weak = Rc::downgrade(inner);
        let mode = st.cube_mode;
        add_formula_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let (Some(win), Some(overlay)) = (
                inner_ref.window_weak.upgrade(),
                inner_ref.toast_weak.upgrade(),
            ) else {
                return;
            };
            present_formula_editor(
                &win,
                &overlay,
                inner_ref.state.clone(),
                state_id,
                mode,
                None,
                Rc::new(|| {}),
            );
        });
    }
    action_flow.insert(&add_formula_btn, -1);

    let add_to_set_btn = gtk4::Button::with_label(tr(locale, "添加到自定义集", "Add to Group"));
    add_to_set_btn.add_css_class("sumo-btn-ghost");
    {
        let inner_weak = Rc::downgrade(inner);
        let mode = st.cube_mode;
        add_to_set_btn.connect_clicked(move |_| {
            if let Some(inner_ref) = inner_weak.upgrade() {
                present_add_to_custom_set_dialog(&inner_ref, state_id, mode);
            }
        });
    }
    action_flow.insert(&add_to_set_btn, -1);

    // "Remove from current set" only visible when selected set is Custom
    if let Some(ref cur_set) = selected_set {
        if cur_set.entity_type == EntityType::Custom {
            if let Some(cur_set_id) = cur_set.id {
                let remove_set_btn =
                    gtk4::Button::with_label(tr(locale, "移出当前集", "Remove from Group"));
                remove_set_btn.add_css_class("sumo-btn-ghost");
                let inner_weak = Rc::downgrade(inner);
                let set_name = cur_set.name.clone();
                let st_name = st.name.clone();
                remove_set_btn.connect_clicked(move |_| {
                    let Some(inner_ref) = inner_weak.upgrade() else {
                        return;
                    };
                    let Some(win) = inner_ref.window_weak.upgrade() else {
                        return;
                    };
                    let heading = tr(locale, "移出当前状态集", "Remove from Group");
                    let body = if locale == AppLocale::EnUs {
                        format!(
                            "Remove \"{st_name}\" from group \"{set_name}\"? The case remains in \"All Cases\"."
                        )
                    } else {
                        format!(
                            "确定将「{st_name}」移出状态集「{set_name}」吗？（状态本体与公式仍保留在「全部状态」中）"
                        )
                    };
                    let inner_confirm = Rc::downgrade(&inner_ref);
                    present_destructive_confirm(
                        &win,
                        heading,
                        &body,
                        sumo_core::t("common.cancel", locale),
                        tr(locale, "移出", "Remove"),
                        move || {
                            let Some(r) = inner_confirm.upgrade() else {
                                return;
                            };
                            let res = {
                                let mut guard = r.state.borrow_mut();
                                let res = guard.storage.remove_state_from_set(state_id, cur_set_id);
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
                                        tr(locale, "已从当前状态集移出", "Removed from group"),
                                    );
                                }
                                Err(err) => show_toast(&r.toast_weak, &err.to_string()),
                            }
                        },
                    );
                });
                action_flow.insert(&remove_set_btn, -1);
            }
        }
    }

    let delete_perm_btn =
        gtk4::Button::with_label(tr(locale, "彻底删除状态", "Delete Permanently"));
    delete_perm_btn.add_css_class("sumo-btn-danger");
    {
        let inner_weak = Rc::downgrade(inner);
        let st_name = st.name.clone();
        delete_perm_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let Some(win) = inner_ref.window_weak.upgrade() else {
                return;
            };
            let heading = tr(locale, "彻底删除状态", "Delete Case Permanently");
            let body = if locale == AppLocale::EnUs {
                format!(
                    "Permanently delete \"{st_name}\" and ALL its formulas across every group? This cannot be undone."
                )
            } else {
                format!(
                    "确定彻底删除状态「{st_name}」及其所有公式与关联吗？此操作不可撤销。"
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
                        let res = guard.storage.delete_state_permanently(state_id);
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
                                tr(locale, "已彻底删除状态", "Case deleted permanently"),
                            );
                        }
                        Err(err) => show_toast(&r.toast_weak, &err.to_string()),
                    }
                },
            );
        });
    }
    action_flow.insert(&delete_perm_btn, -1);

    header_card.append(&action_flow);
    inner.scroll_body.append(&header_card);

    // 2. Formula cards
    if formulas.is_empty() {
        let empty_alg = gtk4::Label::new(Some(tr(
            locale,
            "暂无公式，点击上方「+ 添加公式」录入",
            "No algorithms yet. Click \"+ Add Alg\" above to add one.",
        )));
        empty_alg.add_css_class("sumo-muted");
        empty_alg.set_xalign(0.0);
        inner.scroll_body.append(&empty_alg);
    } else {
        let primary_formula_id = select_primary_formula_id(&formulas);
        for formula in &formulas {
            let is_primary = primary_formula_id.is_some() && formula.id == primary_formula_id;
            let card = build_formula_card(
                inner,
                is_primary,
                formula,
                st.cube_mode,
                stage,
                &palette,
                &letter_overrides,
                locale,
            );
            inner.scroll_body.append(&card);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_formula_card(
    inner: &Rc<DetailInner>,
    is_primary: bool,
    formula: &FormulaRecord,
    mode: CubeMode,
    stage: CubeStageMask,
    palette: &CubeColorPalette,
    letter_overrides: &[LetterImageRecord],
    locale: AppLocale,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    card.add_css_class("sumo-card");

    let formula_id = formula.id.unwrap_or(-1);
    let preview_mode = inner
        .previews
        .borrow()
        .get(&formula_id)
        .copied()
        .unwrap_or(FormulaTransformPreview::Original);

    let base_formula = if formula.formatted.trim().is_empty() {
        formula.content.clone()
    } else {
        formula.formatted.clone()
    };

    let (displayed_formula, transform_badge) =
        resolve_transformed_formula(&base_formula, mode, preview_mode, locale);

    // Top row: badges + mastered toggle + copy + edit + delete
    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let role_lbl = gtk4::Label::new(Some(if formula.is_scramble {
        tr(locale, "打乱", "Scramble")
    } else if is_primary {
        tr(locale, "主公式", "Primary")
    } else {
        tr(locale, "备选", "Alt")
    }));
    role_lbl.add_css_class("sumo-pill");
    if is_primary && !formula.is_scramble {
        role_lbl.add_css_class("sumo-pill-accent");
    }
    top_row.append(&role_lbl);

    if let Some(hand_text) = grip_hand_label(formula.hand, locale) {
        let hand_lbl = gtk4::Label::new(Some(hand_text));
        hand_lbl.add_css_class("sumo-pill");
        top_row.append(&hand_lbl);
    }

    if let Some(badge) = transform_badge {
        let tb = gtk4::Label::new(Some(&badge));
        tb.add_css_class("sumo-pill");
        tb.add_css_class("sumo-pill-accent");
        top_row.append(&tb);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_row.append(&spacer);

    let master_btn = gtk4::Button::with_label(if formula.mastered {
        tr(locale, "✓ 已掌握", "✓ Mastered")
    } else {
        tr(locale, "未掌握", "Learning")
    });
    master_btn.add_css_class(if formula.mastered {
        "sumo-badge-success"
    } else {
        "sumo-btn-ghost"
    });
    master_btn.add_css_class("sumo-pill");
    if let Some(fid) = formula.id {
        let inner_weak = Rc::downgrade(inner);
        master_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let res = {
                let mut guard = inner_ref.state.borrow_mut();
                guard.storage.toggle_formula_mastered(fid)
            };
            match res {
                Ok(_) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                }
                Err(err) => show_toast(&inner_ref.toast_weak, &err.to_string()),
            }
        });
    }
    top_row.append(&master_btn);

    let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
    copy_btn.add_css_class("flat");
    copy_btn.set_tooltip_text(Some(sumo_core::t("common.copy", locale)));
    {
        let toast_weak = inner.toast_weak.clone();
        let text_to_copy = displayed_formula.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&text_to_copy);
                show_toast(&toast_weak, sumo_core::t("common.copied", locale));
            }
        });
    }
    let preview_3d_btn = gtk4::Button::with_label("3D");
    preview_3d_btn.add_css_class("sumo-btn-ghost");
    preview_3d_btn.add_css_class("sumo-mini-btn");
    preview_3d_btn.set_tooltip_text(Some(tr(
        locale,
        "在 3D 视口中加载此公式",
        "Load this algorithm in 3D viewport",
    )));
    {
        let inner_weak = Rc::downgrade(inner);
        let formula_for_3d = displayed_formula.clone();
        let palette_for_3d = palette.clone();
        preview_3d_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let cb_opt = inner_ref.on_preview_formula.borrow().clone();
            if let Some(cb) = cb_opt {
                cb(mode, formula_for_3d.clone(), palette_for_3d.clone(), stage);
            }
        });
    }
    top_row.append(&preview_3d_btn);
    top_row.append(&copy_btn);

    let edit_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit_btn.add_css_class("flat");
    edit_btn.set_tooltip_text(Some(tr(locale, "编辑公式", "Edit Algorithm")));
    {
        let inner_weak = Rc::downgrade(inner);
        let f_clone = formula.clone();
        edit_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let (Some(win), Some(overlay)) = (
                inner_ref.window_weak.upgrade(),
                inner_ref.toast_weak.upgrade(),
            ) else {
                return;
            };
            present_formula_editor(
                &win,
                &overlay,
                inner_ref.state.clone(),
                f_clone.state_id,
                mode,
                Some(f_clone.clone()),
                Rc::new(|| {}),
            );
        });
    }
    top_row.append(&edit_btn);

    if let Some(fid) = formula.id {
        let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        del_btn.add_css_class("flat");
        del_btn.set_tooltip_text(Some(sumo_core::t("common.delete", locale)));
        {
            let inner_weak = Rc::downgrade(inner);
            let f_preview = base_formula.clone();
            del_btn.connect_clicked(move |_| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                let Some(win) = inner_ref.window_weak.upgrade() else {
                    return;
                };
                let heading = tr(locale, "删除公式", "Delete Algorithm");
                let body = if locale == AppLocale::EnUs {
                    format!("Delete algorithm \"{f_preview}\"?")
                } else {
                    format!("确定删除公式「{f_preview}」吗？")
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
                            guard.storage.delete_formula(fid)
                        };
                        match res {
                            Ok(()) => {
                                r.state.notify(StateEvent::LibraryMutated);
                                show_toast(
                                    &r.toast_weak,
                                    tr(locale, "已删除公式", "Algorithm deleted"),
                                );
                            }
                            Err(err) => show_toast(&r.toast_weak, &err.to_string()),
                        }
                    },
                );
            });
        }
        top_row.append(&del_btn);
    }

    card.append(&top_row);

    // Formula monospace strip
    let formula_lbl = gtk4::Label::new(Some(&displayed_formula));
    formula_lbl.add_css_class("sumo-formula-strip");
    formula_lbl.set_xalign(0.0);
    formula_lbl.set_wrap(true);
    formula_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    formula_lbl.set_selectable(true);
    card.append(&formula_lbl);

    // Quick transform preview bar (Original / Inverse / Mirror L<->R / Rotate Y)
    let tx_row = gtk4::FlowBox::new();
    tx_row.set_selection_mode(gtk4::SelectionMode::None);
    tx_row.set_homogeneous(false);
    tx_row.set_min_children_per_line(2);
    tx_row.set_max_children_per_line(4);
    tx_row.set_column_spacing(4);
    tx_row.set_row_spacing(4);
    let tx_buttons = [
        (
            FormulaTransformPreview::Original,
            tr(locale, "原式", "Original"),
            preview_mode == FormulaTransformPreview::Original,
        ),
        (
            FormulaTransformPreview::Inverse,
            tr(locale, "逆公式", "Inverse"),
            preview_mode == FormulaTransformPreview::Inverse,
        ),
        (
            FormulaTransformPreview::MirrorLr,
            tr(locale, "左右镜像", "Mirror L↔R"),
            preview_mode == FormulaTransformPreview::MirrorLr,
        ),
    ];

    for (target_mode, label, active) in tx_buttons {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class(if active {
            "sumo-pill-accent"
        } else {
            "sumo-btn-ghost"
        });
        btn.add_css_class("sumo-pill");
        let inner_weak = Rc::downgrade(inner);
        let base_for_tx = base_formula.clone();
        let palette_for_tx = palette.clone();
        btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            inner_ref
                .previews
                .borrow_mut()
                .insert(formula_id, target_mode);
            let (tx_formula, _) =
                resolve_transformed_formula(&base_for_tx, mode, target_mode, locale);
            let cb_opt = inner_ref.on_preview_formula.borrow().clone();
            refresh_detail(&inner_ref);
            if is_primary {
                if let Some(cb) = cb_opt {
                    cb(mode, tx_formula, palette_for_tx.clone(), stage);
                }
            }
        });
        tx_row.insert(&btn, -1);
    }

    let y_active = matches!(preview_mode, FormulaTransformPreview::RotateY(_));
    let y_label = match preview_mode {
        FormulaTransformPreview::RotateY(1) => tr(locale, "Y 旋转 (y)", "Rotate Y (y)"),
        FormulaTransformPreview::RotateY(2) => tr(locale, "Y 旋转 (y2)", "Rotate Y (y2)"),
        FormulaTransformPreview::RotateY(3) => tr(locale, "Y 旋转 (y')", "Rotate Y (y')"),
        _ => tr(locale, "Y 旋转", "Rotate Y"),
    };
    let y_btn = gtk4::Button::with_label(y_label);
    y_btn.add_css_class(if y_active {
        "sumo-pill-accent"
    } else {
        "sumo-btn-ghost"
    });
    y_btn.add_css_class("sumo-pill");
    {
        let inner_weak = Rc::downgrade(inner);
        let base_for_y = base_formula.clone();
        let palette_for_y = palette.clone();
        y_btn.connect_clicked(move |_| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let next = match inner_ref
                .previews
                .borrow()
                .get(&formula_id)
                .copied()
                .unwrap_or(FormulaTransformPreview::Original)
            {
                FormulaTransformPreview::RotateY(1) => FormulaTransformPreview::RotateY(2),
                FormulaTransformPreview::RotateY(2) => FormulaTransformPreview::RotateY(3),
                FormulaTransformPreview::RotateY(3) => FormulaTransformPreview::Original,
                _ => FormulaTransformPreview::RotateY(1),
            };
            inner_ref.previews.borrow_mut().insert(formula_id, next);
            let (tx_formula, _) = resolve_transformed_formula(&base_for_y, mode, next, locale);
            let cb_opt = inner_ref.on_preview_formula.borrow().clone();
            refresh_detail(&inner_ref);
            if is_primary {
                if let Some(cb) = cb_opt {
                    cb(mode, tx_formula, palette_for_y.clone(), stage);
                }
            }
        });
    }
    tx_row.insert(&y_btn, -1);
    card.append(&tx_row);

    // Remark
    let remapped_remark = remap_color_terms_in_text(&formula.remark, palette, locale);
    if !remapped_remark.trim().is_empty() {
        let remark_lbl = gtk4::Label::new(Some(&remapped_remark));
        remark_lbl.add_css_class("sumo-secondary");
        remark_lbl.set_xalign(0.0);
        remark_lbl.set_wrap(true);
        card.append(&remark_lbl);
    }

    // Move SVG strip (`assets/cube-moves/` + custom overrides)
    let tokens = match validate_formula(&displayed_formula, mode) {
        Ok(v) => v.tokens,
        Err(_) => displayed_formula
            .split_whitespace()
            .map(ToString::to_string)
            .collect(),
    };
    if !tokens.is_empty() {
        let move_strip = build_move_svg_strip(&inner.state, &tokens, mode, letter_overrides);
        card.append(&move_strip);
    }

    card
}

fn build_move_svg_strip(
    state: &AppState,
    tokens: &[String],
    mode: CubeMode,
    letter_overrides: &[LetterImageRecord],
) -> gtk4::FlowBox {
    let flow = gtk4::FlowBox::new();
    flow.set_selection_mode(gtk4::SelectionMode::None);
    flow.set_homogeneous(false);
    flow.set_min_children_per_line(4);
    flow.set_max_children_per_line(14);
    flow.set_column_spacing(4);
    flow.set_row_spacing(4);

    for tok in tokens {
        if tok == "(" || tok == ")" || tok.chars().all(|c| c.is_ascii_digit()) {
            let badge = gtk4::Label::new(Some(tok));
            badge.add_css_class("sumo-pill");
            badge.set_valign(gtk4::Align::Center);
            flow.insert(&badge, -1);
            continue;
        }

        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        tile.add_css_class("sumo-move-tile");

        if let Some(tex) = render_move_icon_texture(state, tok, mode, letter_overrides, 36) {
            let pic = gtk4::Picture::new();
            pic.set_size_request(36, 36);
            pic.set_can_shrink(true);
            pic.set_content_fit(gtk4::ContentFit::Contain);
            pic.set_paintable(Some(&tex));
            tile.append(&pic);
        }

        let lbl = gtk4::Label::new(Some(tok));
        lbl.add_css_class("caption");
        lbl.add_css_class("sumo-muted");
        tile.append(&lbl);

        flow.insert(&tile, -1);
    }

    flow
}

fn resolve_transformed_formula(
    base: &str,
    mode: CubeMode,
    preview: FormulaTransformPreview,
    locale: AppLocale,
) -> (String, Option<String>) {
    match preview {
        FormulaTransformPreview::Original => (base.to_string(), None),
        FormulaTransformPreview::Inverse => match invert_formula(base, mode) {
            Ok(res) => (
                res,
                Some(tr(locale, "预览：逆公式", "Preview: Inverse").to_string()),
            ),
            Err(_) => (base.to_string(), None),
        },
        FormulaTransformPreview::MirrorLr => match mirror_formula_lr(base, mode) {
            Ok(res) => (
                res,
                Some(tr(locale, "预览：左右镜像", "Preview: Mirror L↔R").to_string()),
            ),
            Err(_) => (base.to_string(), None),
        },
        FormulaTransformPreview::RotateY(turns) => {
            match rotate_formula_y(base, turns as i8, mode) {
                Ok(res) => {
                    let tag = match (locale, turns) {
                        (AppLocale::ZhCn, 1) => "预览：y",
                        (AppLocale::ZhCn, 2) => "预览：y2",
                        (AppLocale::ZhCn, _) => "预览：y'",
                        (AppLocale::EnUs, 1) => "Preview: y",
                        (AppLocale::EnUs, 2) => "Preview: y2",
                        (AppLocale::EnUs, _) => "Preview: y'",
                    };
                    (res, Some(tag.to_string()))
                }
                Err(_) => (base.to_string(), None),
            }
        }
    }
}

fn grip_hand_label(hand: GripHand, locale: AppLocale) -> Option<&'static str> {
    match (hand, locale) {
        (GripHand::Top, AppLocale::ZhCn) => Some("上起手"),
        (GripHand::Top, AppLocale::EnUs) => Some("Top Grip"),
        (GripHand::Middle, AppLocale::ZhCn) => Some("中起手"),
        (GripHand::Middle, AppLocale::EnUs) => Some("Mid Grip"),
        (GripHand::Bottom, AppLocale::ZhCn) => Some("下起手"),
        (GripHand::Bottom, AppLocale::EnUs) => Some("Low Grip"),
        (GripHand::None, _) => None,
    }
}

fn present_add_to_custom_set_dialog(inner: &Rc<DetailInner>, state_id: i64, mode: CubeMode) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };

    let (locale, custom_sets, existing_set_ids) = {
        let guard = inner.state.borrow();
        let locale = guard.config.locale;
        let modules = guard.storage.list_modules(mode).unwrap_or_default();
        let mut custom_sets = Vec::new();
        for m in modules {
            if let Some(mid) = m.id {
                if let Ok(sets) = guard.storage.list_sets(mid) {
                    for s in sets {
                        if s.entity_type == EntityType::Custom {
                            custom_sets.push((m.name.clone(), s));
                        }
                    }
                }
            }
        }
        let existing_set_ids: Vec<i64> = guard
            .storage
            .list_sets_for_state(state_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.id)
            .collect();
        (locale, custom_sets, existing_set_ids)
    };

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(locale, "添加到自定义状态集", "Add to Custom Group"));
    dialog.set_content_width(420);
    dialog.set_content_height(460);

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.set_margin_top(12);
    body.set_margin_bottom(14);
    body.set_margin_start(14);
    body.set_margin_end(14);

    if custom_sets.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前阶数暂无自定义状态集，请先在左侧栏点击 + 创建。",
            "No custom groups in this mode yet. Create one in the left sidebar first.",
        )));
        empty.set_wrap(true);
        empty.add_css_class("sumo-muted");
        body.append(&empty);
    } else {
        for (mod_name, set_rec) in custom_sets {
            let Some(set_id) = set_rec.id else {
                continue;
            };
            let already_in = existing_set_ids.contains(&set_id);

            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("sumo-card");

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);
            let title = gtk4::Label::new(Some(&format!(
                "{} · {}",
                sumo_core::localize_builtin_label(&mod_name, locale),
                sumo_core::localize_builtin_label(&set_rec.name, locale)
            )));
            title.set_xalign(0.0);
            title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            text_col.append(&title);
            row.append(&text_col);

            let btn = gtk4::Button::with_label(if already_in {
                tr(locale, "已在集内", "Added")
            } else {
                tr(locale, "加入", "Add")
            });
            btn.add_css_class(if already_in {
                "sumo-btn-ghost"
            } else {
                "sumo-btn-primary"
            });
            btn.set_sensitive(!already_in);
            {
                let inner_weak = Rc::downgrade(inner);
                let dw = dialog.downgrade();
                let dialog_toast = dialog_toast_weak.clone();
                btn.connect_clicked(move |_| {
                    let Some(inner_ref) = inner_weak.upgrade() else {
                        return;
                    };
                    let res = {
                        let mut guard = inner_ref.state.borrow_mut();
                        guard.storage.add_state_to_set(state_id, set_id)
                    };
                    match res {
                        Ok(()) => {
                            inner_ref.state.notify(StateEvent::LibraryMutated);
                            show_toast(
                                &inner_ref.toast_weak,
                                tr(locale, "已加入目标状态集", "Added to group"),
                            );
                            if let Some(d) = dw.upgrade() {
                                d.close();
                            }
                        }
                        Err(err) => show_toast(&dialog_toast, &err.to_string()),
                    }
                });
            }
            row.append(&btn);
            body.append(&row);
        }
    }

    scroll.set_child(Some(&body));
    toolbar.set_content(Some(&scroll));
    dialog.present(Some(&win));
}

fn present_edit_case_dialog(inner: &Rc<DetailInner>, st: StateRecord) {
    let Some(win) = inner.window_weak.upgrade() else {
        return;
    };
    let locale = inner.state.config().locale;

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(locale, "编辑状态信息", "Edit Case Info"));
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
    code_entry.set_text(&st.code);
    code_entry.set_placeholder_text(Some(tr(locale, "状态编码", "Case code")));

    let name_entry = gtk4::Entry::new();
    name_entry.set_text(&st.name);
    name_entry.set_placeholder_text(Some(tr(locale, "状态名称（必填）", "Case name (required)")));

    let desc_entry = gtk4::Entry::new();
    desc_entry.set_text(&st.desc);
    desc_entry.set_placeholder_text(Some(tr(locale, "特征描述", "Recognition description")));

    body.append(&code_entry);
    body.append(&name_entry);
    body.append(&desc_entry);
    toolbar.set_content(Some(&body));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    {
        let inner_weak = Rc::downgrade(inner);
        let dw = dialog.downgrade();
        let code_w = code_entry.downgrade();
        let name_w = name_entry.downgrade();
        let desc_w = desc_entry.downgrade();
        let st_snapshot = st;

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
            let mut updated = st_snapshot.clone();
            updated.code = code_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            updated.name = name;
            updated.desc = desc_w
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();

            let res = {
                let mut guard = inner_ref.state.borrow_mut();
                guard.storage.update_state(&updated)
            };
            match res {
                Ok(()) => {
                    inner_ref.state.notify(StateEvent::LibraryMutated);
                    show_toast(
                        &inner_ref.toast_weak,
                        tr(locale, "状态已更新", "Case updated"),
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
