//! Modal algorithm editor dialog with live `validate_formula` feedback and
//! a `CubeMode`-adaptive move soft keypad.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::{mode_letters, validate_formula, AppLocale, CubeMode, FormulaRecord, GripHand};

use crate::app_state::{AppState, StateEvent};
use crate::ui::dialogs::{attach_dialog_toast_overlay, show_toast, tr};

/// Opens the formula add/edit modal dialog attached to `parent`.
pub fn present_formula_editor(
    parent: &adw::ApplicationWindow,
    toast_overlay: &adw::ToastOverlay,
    state: AppState,
    state_id: i64,
    mode: CubeMode,
    existing: Option<FormulaRecord>,
    on_saved: Rc<dyn Fn()>,
) {
    let locale = state.config().locale;
    let is_edit = existing.is_some();

    let dialog = adw::Dialog::new();
    dialog.set_title(if is_edit {
        tr(locale, "编辑公式", "Edit Algorithm")
    } else {
        tr(locale, "添加公式", "Add Algorithm")
    });
    dialog.set_content_width(640);
    dialog.set_content_height(620);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    header.set_show_start_title_buttons(false);

    let cancel_btn = gtk4::Button::with_label(sumo_core::t("common.cancel", locale));
    cancel_btn.add_css_class("sumo-btn-ghost");
    {
        let dialog_weak = dialog.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }
    header.pack_start(&cancel_btn);

    let save_btn = gtk4::Button::with_label(sumo_core::t("common.save", locale));
    save_btn.add_css_class("sumo-btn-primary");
    header.pack_end(&save_btn);

    toolbar_view.add_top_bar(&header);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_hexpand(true);
    scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(14);
    body.set_margin_bottom(16);
    body.set_margin_start(16);
    body.set_margin_end(16);

    // Header hint
    let mode_badge = gtk4::Label::new(Some(&format!(
        "{}: {}",
        tr(locale, "当前阶数", "Puzzle Mode"),
        mode.as_str()
    )));
    mode_badge.add_css_class("sumo-pill");
    mode_badge.add_css_class("sumo-pill-accent");
    mode_badge.set_halign(gtk4::Align::Start);
    body.append(&mode_badge);

    // Formula TextView
    let formula_label = gtk4::Label::new(Some(tr(
        locale,
        "公式序列（支持空格省略写法与括号重复，例如 (R U R' U')3）",
        "Algorithm Sequence (supports compact notation & repeats, e.g. (R U R' U')3)",
    )));
    formula_label.set_xalign(0.0);
    formula_label.add_css_class("sumo-secondary");
    body.append(&formula_label);

    let text_view = gtk4::TextView::new();
    text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    text_view.set_accepts_tab(false);
    text_view.add_css_class("sumo-formula-strip");
    text_view.set_top_margin(8);
    text_view.set_bottom_margin(8);
    text_view.set_left_margin(10);
    text_view.set_right_margin(10);
    text_view.set_size_request(-1, 78);

    let buffer = text_view.buffer();
    if let Some(ref f) = existing {
        let initial = if f.formatted.trim().is_empty() {
            f.content.as_str()
        } else {
            f.formatted.as_str()
        };
        buffer.set_text(initial);
    }

    let text_frame = gtk4::Frame::new(None);
    text_frame.set_child(Some(&text_view));
    body.append(&text_frame);

    // Live validation label
    let validation_label = gtk4::Label::new(None);
    validation_label.set_xalign(0.0);
    validation_label.set_wrap(true);
    body.append(&validation_label);

    // Soft keypad toolbar (Format / Backspace / Clear / Syntax tokens)
    let keypad_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let keypad_title = gtk4::Label::new(Some(tr(
        locale,
        "魔方步法软键盘（点击直接输入）",
        "Move Soft Keypad (click to insert)",
    )));
    keypad_title.add_css_class("heading");
    keypad_title.set_hexpand(true);
    keypad_title.set_xalign(0.0);
    keypad_toolbar.append(&keypad_title);

    for sym in ["(", ")", "2", "3"] {
        let btn = gtk4::Button::with_label(sym);
        btn.add_css_class("sumo-keypad-btn");
        let buf_clone = buffer.clone();
        let sym_str = sym.to_string();
        btn.connect_clicked(move |_| {
            append_token_to_buffer(&buf_clone, &sym_str);
        });
        keypad_toolbar.append(&btn);
    }

    let format_btn = gtk4::Button::with_label(tr(locale, "格式化", "Format"));
    format_btn.add_css_class("sumo-btn-ghost");
    {
        let buf_clone = buffer.clone();
        format_btn.connect_clicked(move |_| {
            let raw = buffer_text(&buf_clone);
            if let Ok(validated) = validate_formula(&raw, mode) {
                buf_clone.set_text(&validated.formatted);
            }
        });
    }
    keypad_toolbar.append(&format_btn);

    let backspace_btn = gtk4::Button::with_label(tr(locale, "退格", "⌫"));
    backspace_btn.add_css_class("sumo-btn-ghost");
    {
        let buf_clone = buffer.clone();
        backspace_btn.connect_clicked(move |_| {
            pop_last_token_from_buffer(&buf_clone);
        });
    }
    keypad_toolbar.append(&backspace_btn);

    let clear_btn = gtk4::Button::with_label(sumo_core::t("common.clear", locale));
    clear_btn.add_css_class("sumo-btn-ghost");
    {
        let buf_clone = buffer.clone();
        clear_btn.connect_clicked(move |_| {
            buf_clone.set_text("");
        });
    }
    keypad_toolbar.append(&clear_btn);
    body.append(&keypad_toolbar);

    // Move soft keypad grid inside ScrolledWindow
    let keypad_scroll = gtk4::ScrolledWindow::new();
    keypad_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    keypad_scroll.set_min_content_height(155);
    keypad_scroll.set_max_content_height(210);

    let keypad_flow = gtk4::FlowBox::new();
    keypad_flow.set_selection_mode(gtk4::SelectionMode::None);
    keypad_flow.set_homogeneous(true);
    keypad_flow.set_min_children_per_line(4);
    keypad_flow.set_max_children_per_line(8);
    keypad_flow.set_column_spacing(4);
    keypad_flow.set_row_spacing(4);

    for &move_tok in mode_letters(mode) {
        let btn = gtk4::Button::with_label(move_tok);
        btn.add_css_class("sumo-keypad-btn");
        let buf_clone = buffer.clone();
        let tok = move_tok.to_string();
        btn.connect_clicked(move |_| {
            append_token_to_buffer(&buf_clone, &tok);
        });
        keypad_flow.insert(&btn, -1);
    }
    keypad_scroll.set_child(Some(&keypad_flow));
    body.append(&keypad_scroll);

    // GripHand selection
    let grip_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let grip_label = gtk4::Label::new(Some(tr(locale, "起手姿态", "Starting Grip")));
    grip_label.set_xalign(0.0);
    grip_label.set_hexpand(true);
    grip_row.append(&grip_label);

    let selected_hand = Rc::new(RefCell::new(
        existing.as_ref().map_or(GripHand::Middle, |f| f.hand),
    ));

    let grip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    grip_box.add_css_class("sumo-segmented");
    let grip_options = [
        (GripHand::Top, tr(locale, "上起手", "Top")),
        (GripHand::Middle, tr(locale, "中起手", "Middle")),
        (GripHand::Bottom, tr(locale, "下起手", "Bottom")),
        (GripHand::None, tr(locale, "不指定", "None")),
    ];

    let mut first_toggle: Option<gtk4::ToggleButton> = None;
    for (hand_val, label) in grip_options {
        let toggle = gtk4::ToggleButton::with_label(label);
        toggle.add_css_class("sumo-seg-btn");
        if let Some(ref group_head) = first_toggle {
            toggle.set_group(Some(group_head));
        } else {
            first_toggle = Some(toggle.clone());
        }
        toggle.set_active(*selected_hand.borrow() == hand_val);
        let hand_slot = Rc::clone(&selected_hand);
        toggle.connect_toggled(move |btn| {
            if btn.is_active() {
                *hand_slot.borrow_mut() = hand_val;
            }
        });
        grip_box.append(&toggle);
    }
    grip_row.append(&grip_box);
    body.append(&grip_row);

    // isScramble switch
    let scramble_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let scramble_label = gtk4::Label::new(Some(tr(
        locale,
        "标记为打乱公式 (isScramble)",
        "Mark as Scramble (isScramble)",
    )));
    scramble_label.set_xalign(0.0);
    scramble_label.set_hexpand(true);
    let scramble_switch = gtk4::Switch::new();
    scramble_switch.set_valign(gtk4::Align::Center);
    scramble_switch.set_active(existing.as_ref().is_some_and(|f| f.is_scramble));
    scramble_row.append(&scramble_label);
    scramble_row.append(&scramble_switch);
    body.append(&scramble_row);

    // Remark input
    let remark_entry = gtk4::Entry::new();
    remark_entry.set_placeholder_text(Some(tr(
        locale,
        "备注 / 手法记忆提示（可选）",
        "Remark / recognition cue (optional)",
    )));
    if let Some(ref f) = existing {
        remark_entry.set_text(&f.remark);
    }
    body.append(&remark_entry);

    scroll.set_child(Some(&body));
    toolbar_view.set_content(Some(&scroll));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar_view);

    // Live validation updater (capture WeakRef so `buffer.connect_changed` does not form a cycle).
    let update_validation = {
        let buf_weak = buffer.downgrade();
        let val_weak = validation_label.downgrade();
        let save_weak = save_btn.downgrade();
        move || {
            let (Some(buf), Some(lbl), Some(btn)) =
                (buf_weak.upgrade(), val_weak.upgrade(), save_weak.upgrade())
            else {
                return;
            };
            let raw = buffer_text(&buf);
            lbl.remove_css_class("sumo-validation-ok");
            lbl.remove_css_class("sumo-validation-err");

            if raw.trim().is_empty() {
                lbl.set_text(tr(
                    locale,
                    "请输入魔方公式或点击下方软键盘步法",
                    "Enter an algorithm or tap moves from the keypad below",
                ));
                lbl.add_css_class("sumo-muted");
                btn.set_sensitive(false);
                return;
            }
            lbl.remove_css_class("sumo-muted");

            match validate_formula(&raw, mode) {
                Ok(validated) => {
                    let msg =
                        format_valid_status(locale, validated.tokens.len(), &validated.formatted);
                    lbl.set_text(&msg);
                    lbl.add_css_class("sumo-validation-ok");
                    btn.set_sensitive(true);
                }
                Err(err) => {
                    lbl.set_text(&err.to_string());
                    lbl.add_css_class("sumo-validation-err");
                    btn.set_sensitive(false);
                }
            }
        }
    };

    update_validation();
    {
        let updater = update_validation.clone();
        buffer.connect_changed(move |_| updater());
    }

    // Save handler
    {
        let dialog_weak = dialog.downgrade();
        let toast_weak = toast_overlay.downgrade();
        let buf_clone = buffer.clone();
        let hand_slot = Rc::clone(&selected_hand);
        let switch_weak = scramble_switch.downgrade();
        let remark_weak = remark_entry.downgrade();
        let existing_clone = existing;

        save_btn.connect_clicked(move |_| {
            let raw = buffer_text(&buf_clone);
            let validated = match validate_formula(&raw, mode) {
                Ok(v) => v,
                Err(err) => {
                    show_toast(&dialog_toast_weak, &err.to_string());
                    return;
                }
            };

            let is_scramble = switch_weak.upgrade().is_some_and(|s| s.is_active());
            let remark = remark_weak
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let hand = *hand_slot.borrow();

            let save_res = {
                let mut inner = state.borrow_mut();
                if let Some(mut rec) = existing_clone.clone() {
                    rec.content = validated.formatted.clone();
                    rec.formatted = validated.formatted.clone();
                    rec.hand = hand;
                    rec.remark = remark.trim().to_string();
                    rec.is_scramble = is_scramble;
                    inner.storage.update_formula(&rec)
                } else {
                    let next_sort = inner
                        .storage
                        .list_formulas_for_state(state_id)
                        .map(|list| i64::try_from(list.len()).unwrap_or(i64::MAX))
                        .unwrap_or(0);
                    let rec = FormulaRecord {
                        id: None,
                        state_id,
                        content: validated.formatted.clone(),
                        formatted: validated.formatted.clone(),
                        hand,
                        remark: remark.trim().to_string(),
                        mastered: false,
                        is_scramble,
                        sort: next_sort,
                        cube_mode: mode,
                        create_time: String::new(),
                    };
                    inner.storage.add_formula(&rec).map(|_| ())
                }
            };

            match save_res {
                Ok(()) => {
                    state.notify(StateEvent::LibraryMutated);
                    on_saved();
                    show_toast(&toast_weak, tr(locale, "公式已保存", "Algorithm saved"));
                    if let Some(d) = dialog_weak.upgrade() {
                        d.close();
                    }
                }
                Err(err) => {
                    show_toast(&dialog_toast_weak, &err.to_string());
                }
            }
        });
    }

    dialog.present(Some(parent));
}

fn buffer_text(buffer: &gtk4::TextBuffer) -> String {
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    buffer.text(&start, &end, false).to_string()
}

fn append_token_to_buffer(buffer: &gtk4::TextBuffer, token: &str) {
    let mut current = buffer_text(buffer);
    let trimmed_end = current.trim_end();
    let needs_space = !trimmed_end.is_empty()
        && token != ")"
        && !(token.chars().all(|c| c.is_ascii_digit()) && trimmed_end.ends_with(')'))
        && !trimmed_end.ends_with('(');

    current = trimmed_end.to_string();
    if needs_space {
        current.push(' ');
    }
    current.push_str(token);
    buffer.set_text(&current);
}

fn pop_last_token_from_buffer(buffer: &gtk4::TextBuffer) {
    let current = buffer_text(buffer);
    let trimmed = current.trim_end();
    if trimmed.is_empty() {
        buffer.set_text("");
        return;
    }

    if let Some(last_space) = trimmed.rfind(char::is_whitespace) {
        buffer.set_text(trimmed[..last_space].trim_end());
    } else {
        buffer.set_text("");
    }
}

fn format_valid_status(locale: AppLocale, token_count: usize, formatted: &str) -> String {
    match locale {
        AppLocale::ZhCn => format!("✓ 语法有效（{token_count} 步）· 规范化：{formatted}"),
        AppLocale::EnUs => format!("✓ Valid ({token_count} tokens) · Normalized: {formatted}"),
    }
}
