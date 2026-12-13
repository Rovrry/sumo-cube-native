//! Interactive Cairo 2D cube legend template painter (`TopView` / `FullNet`) and safe external
//! SVG/raster image importer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use roxmltree::{Document, ParsingOptions};
use sumo_core::cube::color_scheme::wca_color_def;
use sumo_core::legend::{
    legend_template_hitboxes, render_legend_svg_from_hitboxes, sanitize_image_payload,
    sanitize_svg, LegendCellHitbox, LegendCellShape, LegendTemplateVariant,
};
use sumo_core::{AppLocale, CubeMode, ImageType, WcaColorId};

use crate::move_assets::decode_raster_data_uri_texture;
use crate::svg_cache::render_svg_to_pixbuf;
use crate::ui::dialogs::{attach_dialog_toast_overlay, show_toast, tr};

/// Canonical SVG viewBox side length used by `sumo_core::legend::svg_generator`.
pub const LEGEND_VIEWBOX_SIZE: f64 = 120.0;
/// Canvas margin padding in widget pixels around the square template viewport.
pub const PAINTER_CANVAS_PADDING: f64 = 14.0;
/// Blank neutral sticker fill color (matches `sumo_core`'s blank template).
pub const BLANK_FILL_HEX: &str = "#CBD5E1";
/// Stage-mask neutral slate gray fill color.
pub const MASK_FILL_HEX: &str = "#525E70";
const STROKE_HEX: &str = "#1E293B";
/// Maximum allowed external legend image file size (5 MiB).
pub const MAX_EXTERNAL_IMAGE_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PainterSurfaceMode {
    Template(LegendTemplateVariant),
    External,
}

#[derive(Debug, Clone)]
struct SwatchEntry {
    hex: &'static str,
    zh_label: &'static str,
    en_label: &'static str,
    is_eraser: bool,
}

fn palette_swatches() -> Vec<SwatchEntry> {
    let mut list = Vec::with_capacity(8);
    for id in [
        WcaColorId::White,
        WcaColorId::Yellow,
        WcaColorId::Green,
        WcaColorId::Blue,
        WcaColorId::Orange,
        WcaColorId::Red,
    ] {
        let def = wca_color_def(id);
        list.push(SwatchEntry {
            hex: def.hex,
            zh_label: def.zh_full,
            en_label: def.en,
            is_eraser: false,
        });
    }
    list.push(SwatchEntry {
        hex: MASK_FILL_HEX,
        zh_label: "灰块遮罩",
        en_label: "Stage Mask Gray",
        is_eraser: false,
    });
    list.push(SwatchEntry {
        hex: BLANK_FILL_HEX,
        zh_label: "空白橡皮擦",
        en_label: "Blank Eraser",
        is_eraser: true,
    });
    list
}

/// Computes the centered square viewport `(offset_x, offset_y, side)` inside a widget of size
/// `(widget_w, widget_h)` with `padding` px margins.
pub fn viewbox_layout_metrics(
    widget_w: f64,
    widget_h: f64,
    padding: f64,
) -> Option<(f64, f64, f64)> {
    if !widget_w.is_finite() || !widget_h.is_finite() || !padding.is_finite() || padding < 0.0 {
        return None;
    }
    let avail_w = (widget_w - 2.0 * padding).max(0.0);
    let avail_h = (widget_h - 2.0 * padding).max(0.0);
    let side = avail_w.min(avail_h);
    if side <= 1.0 {
        return None;
    }
    let offset_x = (widget_w - side) * 0.5;
    let offset_y = (widget_h - side) * 0.5;
    Some((offset_x, offset_y, side))
}

/// Maps widget pointer coordinates `(wx, wy)` inside `(widget_w, widget_h)` into `0.0..=120.0`
/// SVG viewBox coordinates matching Cairo rendering.
pub fn widget_to_viewbox_coords(
    wx: f64,
    wy: f64,
    widget_w: f64,
    widget_h: f64,
    padding: f64,
) -> Option<(f64, f64)> {
    if !wx.is_finite() || !wy.is_finite() {
        return None;
    }
    let (offset_x, offset_y, side) = viewbox_layout_metrics(widget_w, widget_h, padding)?;
    let vx = ((wx - offset_x) / side) * LEGEND_VIEWBOX_SIZE;
    let vy = ((wy - offset_y) / side) * LEGEND_VIEWBOX_SIZE;
    if (0.0..=LEGEND_VIEWBOX_SIZE).contains(&vx) && (0.0..=LEGEND_VIEWBOX_SIZE).contains(&vy) {
        Some((vx, vy))
    } else {
        None
    }
}

/// Parses `#RRGGBB` or `#RGB` hex string into normalized `(r, g, b)` floats in `0.0..=1.0`.
pub fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let raw = hex.trim().strip_prefix('#')?;
    match raw.len() {
        6 => {
            let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
            let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
            let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
            Some((
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ))
        }
        3 => {
            let r = u8::from_str_radix(&raw[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&raw[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&raw[2..3], 16).ok()? * 17;
            Some((
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ))
        }
        _ => None,
    }
}

/// Parses `data-cell="<id>"` and `fill="<color>"` attributes from an SVG string safely
/// (`allow_dtd: false`).
pub fn parse_svg_cell_fills(svg: &str) -> HashMap<String, String> {
    let mut fills = HashMap::new();
    let trimmed = svg.trim();
    if trimmed.is_empty() {
        return fills;
    }
    let opts = ParsingOptions {
        allow_dtd: false,
        ..Default::default()
    };
    let Ok(doc) = Document::parse_with_options(trimmed, opts) else {
        return fills;
    };

    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let Some(cell_id) = node.attribute("data-cell") else {
            continue;
        };
        let Some(fill) = node.attribute("fill") else {
            continue;
        };
        let clean_id = cell_id.trim();
        let clean_fill = fill.trim();
        if !clean_id.is_empty() && parse_hex_rgb(clean_fill).is_some() {
            fills.insert(clean_id.to_string(), clean_fill.to_ascii_uppercase());
        }
    }

    fills
}

/// Infers whether `svg` was built from `TopView` or `FullNet` template hitboxes.
pub fn detect_template_variant(svg: &str) -> Option<LegendTemplateVariant> {
    let fills = parse_svg_cell_fills(svg);
    if fills.is_empty() {
        return None;
    }
    let has_top_bars = fills.keys().any(|k| {
        k.starts_with("BT") || k.starts_with("FT") || k.starts_with("LT") || k.starts_with("RT")
    });
    if has_top_bars {
        Some(LegendTemplateVariant::TopView)
    } else if fills
        .keys()
        .any(|k| k.starts_with('U') || k.starts_with('F') || k.starts_with('R'))
    {
        Some(LegendTemplateVariant::FullNet)
    } else {
        None
    }
}

/// Renders painted cell fills back into a sanitized `120×120` SVG using
/// [`render_legend_svg_from_hitboxes`] and [`sanitize_svg`].
pub fn export_painted_svg(
    mode: CubeMode,
    variant: LegendTemplateVariant,
    cell_fills: &HashMap<String, String>,
) -> Option<String> {
    let raw_svg = render_legend_svg_from_hitboxes(mode, variant, |hb| {
        cell_fills
            .get(&hb.cell_id)
            .map(String::as_str)
            .unwrap_or(BLANK_FILL_HEX)
    });
    sanitize_svg(&raw_svg)
}

fn external_image_too_large_error() -> String {
    format!(
        "image file exceeds {} MiB limit",
        MAX_EXTERNAL_IMAGE_BYTES / (1024 * 1024)
    )
}

/// Verifies local file size via filesystem metadata against [`MAX_EXTERNAL_IMAGE_BYTES`]
/// before reading its contents into memory.
pub fn read_bounded_local_legend_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_EXTERNAL_IMAGE_BYTES as u64 {
        return Err(external_image_too_large_error());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// Validates and encodes external image file bytes (`.svg`, `.png`, `.jpg`, `.jpeg`, `.webp`)
/// into a sanitized `(payload, ImageType)` tuple suitable for `Storage::update_state`.
pub fn import_external_legend_bytes(
    file_name_or_ext: &str,
    bytes: &[u8],
) -> Result<(String, ImageType), String> {
    if bytes.is_empty() {
        return Err("image file is empty".to_string());
    }
    if bytes.len() > MAX_EXTERNAL_IMAGE_BYTES {
        return Err(external_image_too_large_error());
    }

    let ext = file_name_or_ext
        .rsplit('.')
        .next()
        .unwrap_or(file_name_or_ext)
        .trim()
        .to_ascii_lowercase();

    match ext.as_str() {
        "svg" => {
            let raw_text = std::str::from_utf8(bytes)
                .map_err(|_| "SVG file must be valid UTF-8 text".to_string())?;
            let (clean, img_type) = sanitize_image_payload(raw_text, "svg");
            if img_type != ImageType::Svg || clean.is_empty() {
                return Err("SVG file failed security sanitization".to_string());
            }
            Ok((clean, ImageType::Svg))
        }
        "png" | "jpg" | "jpeg" | "webp" => {
            if !has_valid_raster_magic(&ext, bytes) {
                return Err(format!(
                    "file content does not match .{ext} image signature"
                ));
            }
            let mime = match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                _ => return Err("unsupported image extension".to_string()),
            };
            let encoded = STANDARD.encode(bytes);
            let data_uri = format!("data:{mime};base64,{encoded}");
            let (clean, img_type) = sanitize_image_payload(&data_uri, &ext);
            if clean.is_empty() || img_type == ImageType::Empty || img_type == ImageType::Svg {
                return Err("failed to validate raster data URI".to_string());
            }
            Ok((clean, img_type))
        }
        other => Err(format!(
            "unsupported image format \".{other}\" (supported: svg, png, jpg, jpeg, webp)"
        )),
    }
}

fn has_valid_raster_magic(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "jpg" | "jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

struct PainterDialogState {
    mode: CubeMode,
    locale: AppLocale,
    surface_mode: Cell<PainterSurfaceMode>,
    variant: Cell<LegendTemplateVariant>,
    active_hex: RefCell<String>,
    cell_fills: RefCell<HashMap<String, String>>,
    external_payload: RefCell<Option<(String, ImageType)>>,
    syncing_toggles: Cell<bool>,

    window_weak: glib::WeakRef<gtk4::Window>,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    canvas_stack: gtk4::Stack,
    drawing_area: gtk4::DrawingArea,
    external_picture: gtk4::Picture,
    external_hint: gtk4::Label,
    top_btn: gtk4::ToggleButton,
    full_btn: gtk4::ToggleButton,
    reset_btn: gtk4::Button,
}

/// Opens the interactive Cairo 2D legend template painter and external SVG/raster replacement dialog.
pub fn open_legend_painter_dialog(
    parent: &impl IsA<gtk4::Window>,
    mode: CubeMode,
    current_svg: &str,
    on_save: Rc<dyn Fn(String, ImageType)>,
) {
    open_legend_painter_dialog_with_options(
        parent,
        mode,
        current_svg,
        ImageType::Svg,
        AppLocale::ZhCn,
        None,
        on_save,
    );
}

/// Localized variant of [`open_legend_painter_dialog`] supporting initial raster/SVG `ImageType`
/// and optional `adw::ToastOverlay` feedback.
pub fn open_legend_painter_dialog_with_options(
    parent: &impl IsA<gtk4::Window>,
    mode: CubeMode,
    current_image: &str,
    current_image_type: ImageType,
    locale: AppLocale,
    _toast_overlay: Option<&adw::ToastOverlay>,
    on_save: Rc<dyn Fn(String, ImageType)>,
) {
    let init = resolve_initial_painter_state(current_image, current_image_type);
    let init_surface = init.surface_mode;
    let init_variant = init.variant;
    let init_fills = init.cell_fills;
    let init_external = init.external_payload;

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(locale, "编辑 2D 状态图例", "Edit 2D Case Legend"));
    dialog.set_content_width(540);
    dialog.set_content_height(610);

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

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(14);
    body.set_margin_start(16);
    body.set_margin_end(16);

    // Top row: Template mode toggle (TopView / FullNet) + Import external image + Reset Blank
    let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let view_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
    view_seg.add_css_class("sumo-segmented");

    let top_btn = gtk4::ToggleButton::with_label(tr(locale, "顶视图", "Top View"));
    top_btn.add_css_class("sumo-seg-btn");
    let full_btn = gtk4::ToggleButton::with_label(tr(locale, "展开立面", "3-Face Net"));
    full_btn.add_css_class("sumo-seg-btn");
    full_btn.set_group(Some(&top_btn));

    top_btn.set_active(
        init_surface != PainterSurfaceMode::External
            && init_variant == LegendTemplateVariant::TopView,
    );
    full_btn.set_active(
        init_surface != PainterSurfaceMode::External
            && init_variant == LegendTemplateVariant::FullNet,
    );

    view_seg.append(&top_btn);
    view_seg.append(&full_btn);
    top_bar.append(&view_seg);

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let import_btn =
        gtk4::Button::with_label(tr(locale, "导入外部图片 / SVG", "Import Image / SVG"));
    import_btn.add_css_class("sumo-btn-ghost");
    top_bar.append(&import_btn);

    let reset_btn = gtk4::Button::with_label(tr(locale, "清空空白", "Reset Blank"));
    reset_btn.add_css_class("sumo-btn-ghost");
    top_bar.append(&reset_btn);
    body.append(&top_bar);

    // Interactive Canvas Stack: Cairo template DrawingArea vs External Image preview
    let canvas_stack = gtk4::Stack::new();
    canvas_stack.add_css_class("sumo-painter-canvas");
    canvas_stack.set_hexpand(true);
    canvas_stack.set_vexpand(true);
    canvas_stack.set_size_request(320, 310);

    let drawing_area = gtk4::DrawingArea::new();
    drawing_area.set_hexpand(true);
    drawing_area.set_vexpand(true);
    drawing_area.set_content_width(320);
    drawing_area.set_content_height(310);

    let external_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    external_box.set_valign(gtk4::Align::Center);
    external_box.set_halign(gtk4::Align::Center);
    external_box.set_margin_top(14);
    external_box.set_margin_bottom(14);
    external_box.set_margin_start(14);
    external_box.set_margin_end(14);

    let external_picture = gtk4::Picture::new();
    external_picture.set_size_request(220, 220);
    external_picture.set_can_shrink(true);
    external_picture.set_content_fit(gtk4::ContentFit::Contain);

    let external_hint = gtk4::Label::new(Some(tr(
        locale,
        "当前正在预览外部图片图例；点击上方「顶视图」或「展开立面」可切回内置填色模板。",
        "Previewing external legend image. Switch to Top View or 3-Face Net above to paint a template.",
    )));
    external_hint.add_css_class("sumo-secondary");
    external_hint.add_css_class("caption");
    external_hint.set_wrap(true);
    external_hint.set_justify(gtk4::Justification::Center);

    external_box.append(&external_picture);
    external_box.append(&external_hint);

    canvas_stack.add_named(&drawing_area, Some("template"));
    canvas_stack.add_named(&external_box, Some("external"));
    body.append(&canvas_stack);

    // Color Palette Row (6 WCA colors + Masked Slate Gray + Blank Eraser)
    let palette_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    palette_card.add_css_class("sumo-card");

    let palette_lbl = gtk4::Label::new(Some(tr(
        locale,
        "调色盘（左键点击或拖拽填色，右键快速擦除为底色）",
        "Palette (Click or drag to paint, right-click to erase)",
    )));
    palette_lbl.add_css_class("sumo-secondary");
    palette_lbl.add_css_class("caption");
    palette_lbl.set_xalign(0.0);
    palette_card.append(&palette_lbl);

    let swatch_row = gtk4::FlowBox::new();
    swatch_row.set_selection_mode(gtk4::SelectionMode::None);
    swatch_row.set_homogeneous(false);
    swatch_row.set_min_children_per_line(4);
    swatch_row.set_max_children_per_line(8);
    swatch_row.set_column_spacing(8);
    swatch_row.set_row_spacing(6);

    let swatches = palette_swatches();
    let active_color_hint = gtk4::Label::new(None);
    active_color_hint.add_css_class("sumo-muted");
    active_color_hint.add_css_class("caption");
    active_color_hint.set_xalign(0.0);

    let parent_win_weak = parent.upcast_ref::<gtk4::Window>().downgrade();
    let toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    let state = Rc::new(PainterDialogState {
        mode,
        locale,
        surface_mode: Cell::new(init_surface),
        variant: Cell::new(init_variant),
        active_hex: RefCell::new(wca_color_def(WcaColorId::Yellow).hex.to_string()),
        cell_fills: RefCell::new(init_fills),
        external_payload: RefCell::new(init_external),
        syncing_toggles: Cell::new(false),
        window_weak: parent_win_weak,
        toast_weak,
        canvas_stack: canvas_stack.clone(),
        drawing_area: drawing_area.clone(),
        external_picture,
        external_hint,
        top_btn: top_btn.clone(),
        full_btn: full_btn.clone(),
        reset_btn: reset_btn.clone(),
    });

    let mut swatch_head: Option<gtk4::ToggleButton> = None;
    for sw in &swatches {
        let btn = gtk4::ToggleButton::new();
        btn.add_css_class("sumo-palette-swatch");
        btn.set_tooltip_text(Some(if locale == AppLocale::EnUs {
            sw.en_label
        } else {
            sw.zh_label
        }));
        btn.set_child(Some(&build_swatch_circle(sw.hex, sw.is_eraser)));

        if let Some(ref head) = swatch_head {
            btn.set_group(Some(head));
        } else {
            swatch_head = Some(btn.clone());
        }
        let is_default_yellow = sw
            .hex
            .eq_ignore_ascii_case(wca_color_def(WcaColorId::Yellow).hex);
        btn.set_active(is_default_yellow);

        let state_weak = Rc::downgrade(&state);
        let hint_weak = active_color_hint.downgrade();
        let hex_str = sw.hex.to_string();
        let label_text = if locale == AppLocale::EnUs {
            sw.en_label
        } else {
            sw.zh_label
        };
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            if let Some(st) = state_weak.upgrade() {
                *st.active_hex.borrow_mut() = hex_str.clone();
            }
            if let Some(lbl) = hint_weak.upgrade() {
                lbl.set_text(&format!(
                    "{}: {label_text} ({hex_str})",
                    tr(locale, "当前画笔", "Active Brush")
                ));
            }
        });

        swatch_row.insert(&btn, -1);
    }
    active_color_hint.set_text(&format!(
        "{}: {} ({})",
        tr(locale, "当前画笔", "Active Brush"),
        tr(locale, "黄色", "Yellow"),
        wca_color_def(WcaColorId::Yellow).hex
    ));

    palette_card.append(&swatch_row);
    palette_card.append(&active_color_hint);
    body.append(&palette_card);

    toolbar.set_content(Some(&body));

    // Cairo Draw Func
    {
        let state_weak = Rc::downgrade(&state);
        drawing_area.set_draw_func(move |_area, cr, width, height| {
            let Some(st) = state_weak.upgrade() else {
                return;
            };
            let hitboxes = legend_template_hitboxes(st.mode, st.variant.get());
            let fills = st.cell_fills.borrow();
            draw_template_cairo(cr, f64::from(width), f64::from(height), &hitboxes, &fills);
        });
    }

    // Left-click / drag paint gesture
    {
        let drag = gtk4::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        let drag_origin = Rc::new(Cell::new((0.0_f64, 0.0_f64)));

        {
            let state_weak = Rc::downgrade(&state);
            let origin_slot = Rc::clone(&drag_origin);
            drag.connect_drag_begin(move |_, x, y| {
                origin_slot.set((x, y));
                if let Some(st) = state_weak.upgrade() {
                    let active = st.active_hex.borrow().clone();
                    paint_at_widget_point(&st, x, y, &active);
                }
            });
        }
        {
            let state_weak = Rc::downgrade(&state);
            let origin_slot = Rc::clone(&drag_origin);
            drag.connect_drag_update(move |_, dx, dy| {
                if let Some(st) = state_weak.upgrade() {
                    let (sx, sy) = origin_slot.get();
                    let active = st.active_hex.borrow().clone();
                    paint_at_widget_point(&st, sx + dx, sy + dy, &active);
                }
            });
        }
        drawing_area.add_controller(drag);
    }

    // Right-click instant eraser
    {
        let right_click = gtk4::GestureClick::new();
        right_click.set_button(gdk::BUTTON_SECONDARY);
        let state_weak = Rc::downgrade(&state);
        right_click.connect_pressed(move |_, _n, x, y| {
            if let Some(st) = state_weak.upgrade() {
                paint_at_widget_point(&st, x, y, BLANK_FILL_HEX);
            }
        });
        drawing_area.add_controller(right_click);
    }

    // Template variant switch buttons
    for (btn, target_variant) in [
        (&top_btn, LegendTemplateVariant::TopView),
        (&full_btn, LegendTemplateVariant::FullNet),
    ] {
        let state_weak = Rc::downgrade(&state);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            let Some(st) = state_weak.upgrade() else {
                return;
            };
            if st.syncing_toggles.get() {
                return;
            }
            st.variant.set(target_variant);
            st.surface_mode
                .set(PainterSurfaceMode::Template(target_variant));
            sync_surface_ui(&st);
        });
    }

    // Reset Blank button
    {
        let state_weak = Rc::downgrade(&state);
        reset_btn.connect_clicked(move |_| {
            let Some(st) = state_weak.upgrade() else {
                return;
            };
            st.cell_fills.borrow_mut().clear();
            let v = st.variant.get();
            st.surface_mode.set(PainterSurfaceMode::Template(v));
            sync_surface_ui(&st);
        });
    }

    // Import External Image / SVG button
    {
        let state_weak = Rc::downgrade(&state);
        import_btn.connect_clicked(move |_| {
            let Some(st) = state_weak.upgrade() else {
                return;
            };
            open_external_image_chooser(&st);
        });
    }

    // Save button
    {
        let state_weak = Rc::downgrade(&state);
        let dw = dialog.downgrade();
        save_btn.connect_clicked(move |_| {
            let Some(st) = state_weak.upgrade() else {
                return;
            };
            let result = match st.surface_mode.get() {
                PainterSurfaceMode::Template(variant) => {
                    let fills = st.cell_fills.borrow();
                    export_painted_svg(st.mode, variant, &fills).map(|svg| (svg, ImageType::Svg))
                }
                PainterSurfaceMode::External => st.external_payload.borrow().clone(),
            };

            match result {
                Some((payload, img_type)) => {
                    on_save(payload, img_type);
                    if let Some(d) = dw.upgrade() {
                        d.close();
                    }
                }
                None => {
                    show_toast(
                        &st.toast_weak,
                        tr(
                            locale,
                            "无法生成有效图例内容",
                            "Unable to export valid legend image",
                        ),
                    );
                }
            }
        });
    }

    sync_surface_ui(&state);
    let state_keep = Rc::new(RefCell::new(Some(state)));
    dialog.connect_closed(move |_| {
        state_keep.borrow_mut().take();
    });
    dialog.present(Some(parent.upcast_ref::<gtk4::Window>()));
}

struct InitialPainterState {
    surface_mode: PainterSurfaceMode,
    variant: LegendTemplateVariant,
    cell_fills: HashMap<String, String>,
    external_payload: Option<(String, ImageType)>,
}

fn resolve_initial_painter_state(
    current_image: &str,
    current_image_type: ImageType,
) -> InitialPainterState {
    let trimmed = current_image.trim();
    if trimmed.is_empty() || current_image_type == ImageType::Empty {
        return InitialPainterState {
            surface_mode: PainterSurfaceMode::Template(LegendTemplateVariant::FullNet),
            variant: LegendTemplateVariant::FullNet,
            cell_fills: HashMap::new(),
            external_payload: None,
        };
    }

    let hint = match current_image_type {
        ImageType::Svg => "svg",
        ImageType::Png => "png",
        ImageType::Jpeg => "jpeg",
        ImageType::Webp => "webp",
        ImageType::Empty => "",
    };
    let (clean, resolved_type) = sanitize_image_payload(trimmed, hint);

    match resolved_type {
        ImageType::Svg => {
            if let Some(variant) = detect_template_variant(&clean) {
                let fills = parse_svg_cell_fills(&clean);
                InitialPainterState {
                    surface_mode: PainterSurfaceMode::Template(variant),
                    variant,
                    cell_fills: fills,
                    external_payload: None,
                }
            } else {
                InitialPainterState {
                    surface_mode: PainterSurfaceMode::External,
                    variant: LegendTemplateVariant::FullNet,
                    cell_fills: HashMap::new(),
                    external_payload: Some((clean, ImageType::Svg)),
                }
            }
        }
        ImageType::Png | ImageType::Jpeg | ImageType::Webp => InitialPainterState {
            surface_mode: PainterSurfaceMode::External,
            variant: LegendTemplateVariant::FullNet,
            cell_fills: HashMap::new(),
            external_payload: Some((clean, resolved_type)),
        },
        ImageType::Empty => InitialPainterState {
            surface_mode: PainterSurfaceMode::Template(LegendTemplateVariant::FullNet),
            variant: LegendTemplateVariant::FullNet,
            cell_fills: HashMap::new(),
            external_payload: None,
        },
    }
}

fn sync_surface_ui(st: &Rc<PainterDialogState>) {
    st.syncing_toggles.set(true);
    match st.surface_mode.get() {
        PainterSurfaceMode::Template(variant) => {
            st.top_btn
                .set_active(variant == LegendTemplateVariant::TopView);
            st.full_btn
                .set_active(variant == LegendTemplateVariant::FullNet);
            st.reset_btn.set_sensitive(true);
            st.canvas_stack.set_visible_child_name("template");
            st.drawing_area.queue_draw();
        }
        PainterSurfaceMode::External => {
            st.top_btn.set_active(false);
            st.full_btn.set_active(false);
            st.reset_btn.set_sensitive(false);
            if let Some((ref payload, img_type)) = *st.external_payload.borrow() {
                let tex = match img_type {
                    ImageType::Svg => render_svg_to_pixbuf(payload, 220, 220)
                        .map(|pb| gdk::Texture::for_pixbuf(&pb)),
                    ImageType::Png | ImageType::Jpeg | ImageType::Webp => {
                        decode_raster_data_uri_texture(payload)
                    }
                    ImageType::Empty => None,
                };
                st.external_picture.set_paintable(tex.as_ref());
                if tex.is_none() {
                    st.external_hint.set_text(tr(
                        st.locale,
                        "外部图例解码失败，请重新导入有效图片。",
                        "Failed to decode external image. Please import a valid file.",
                    ));
                } else {
                    st.external_hint.set_text(tr(
                        st.locale,
                        "当前正在预览外部图片图例；点击上方「顶视图」或「展开立面」可切回内置填色模板。",
                        "Previewing external legend image. Switch to Top View or 3-Face Net above to paint a template.",
                    ));
                }
            }
            st.canvas_stack.set_visible_child_name("external");
        }
    }
    st.syncing_toggles.set(false);
}

fn paint_at_widget_point(st: &Rc<PainterDialogState>, wx: f64, wy: f64, fill_hex: &str) {
    if !matches!(st.surface_mode.get(), PainterSurfaceMode::Template(_)) {
        return;
    }
    let w = f64::from(st.drawing_area.width());
    let h = f64::from(st.drawing_area.height());
    let Some((vx, vy)) = widget_to_viewbox_coords(wx, wy, w, h, PAINTER_CANVAS_PADDING) else {
        return;
    };
    let hitboxes = legend_template_hitboxes(st.mode, st.variant.get());
    if let Some(hb) = hitboxes.iter().find(|hb| hb.contains_point(vx, vy)) {
        let mut fills = st.cell_fills.borrow_mut();
        let current = fills
            .get(&hb.cell_id)
            .map(String::as_str)
            .unwrap_or(BLANK_FILL_HEX);
        if !current.eq_ignore_ascii_case(fill_hex) {
            fills.insert(hb.cell_id.clone(), fill_hex.to_ascii_uppercase());
            drop(fills);
            st.drawing_area.queue_draw();
        }
    }
}

fn draw_template_cairo(
    cr: &gtk4::cairo::Context,
    widget_w: f64,
    widget_h: f64,
    hitboxes: &[LegendCellHitbox],
    cell_fills: &HashMap<String, String>,
) {
    let Some((offset_x, offset_y, side)) =
        viewbox_layout_metrics(widget_w, widget_h, PAINTER_CANVAS_PADDING)
    else {
        return;
    };
    let scale = side / LEGEND_VIEWBOX_SIZE;
    let stroke_rgb = parse_hex_rgb(STROKE_HEX).unwrap_or((0.12, 0.16, 0.23));

    let _ = cr.save();
    cr.translate(offset_x, offset_y);
    cr.scale(scale, scale);

    for hb in hitboxes {
        let fill_hex = cell_fills
            .get(&hb.cell_id)
            .map(String::as_str)
            .unwrap_or(BLANK_FILL_HEX);
        let fill_rgb = parse_hex_rgb(fill_hex).unwrap_or((0.796, 0.835, 0.882));

        match &hb.shape {
            LegendCellShape::Rect {
                x,
                y,
                width,
                height,
                rx,
            } => {
                cairo_rounded_rect(cr, *x, *y, *width, *height, *rx);
            }
            LegendCellShape::Polygon { points } => {
                cr.new_path();
                cr.move_to(points[0].0, points[0].1);
                cr.line_to(points[1].0, points[1].1);
                cr.line_to(points[2].0, points[2].1);
                cr.line_to(points[3].0, points[3].1);
                cr.close_path();
            }
        }

        cr.set_source_rgb(fill_rgb.0, fill_rgb.1, fill_rgb.2);
        let _ = cr.fill_preserve();

        cr.set_source_rgb(stroke_rgb.0, stroke_rgb.1, stroke_rgb.2);
        cr.set_line_width(hb.stroke_width);
        cr.set_line_join(gtk4::cairo::LineJoin::Round);
        let _ = cr.stroke();
    }

    let _ = cr.restore();
}

fn cairo_rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, rx: f64) {
    let r = rx.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 1e-3 {
        cr.rectangle(x, y, w, h);
        return;
    }
    let half_pi = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -half_pi, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, half_pi);
    cr.arc(x + r, y + h - r, r, half_pi, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * half_pi);
    cr.close_path();
}

fn build_swatch_circle(hex: &str, is_eraser: bool) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(20);
    area.set_content_height(20);
    let rgb = parse_hex_rgb(hex).unwrap_or((0.8, 0.84, 0.88));

    area.set_draw_func(move |_, cr, width, height| {
        let w = f64::from(width);
        let h = f64::from(height);
        let r = (w.min(h) * 0.5) - 1.5;
        if r <= 0.0 {
            return;
        }
        let cx = w * 0.5;
        let cy = h * 0.5;

        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
        let _ = cr.fill_preserve();

        if is_eraser {
            cr.set_source_rgb(0.39, 0.45, 0.55);
            cr.set_line_width(1.6);
            cr.move_to(cx - r * 0.55, cy + r * 0.55);
            cr.line_to(cx + r * 0.55, cy - r * 0.55);
            let _ = cr.stroke();
        } else {
            cr.set_source_rgba(0.12, 0.16, 0.23, 0.25);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
    });
    area
}

fn open_external_image_chooser(st: &Rc<PainterDialogState>) {
    let Some(win) = st.window_weak.upgrade() else {
        return;
    };
    let locale = st.locale;

    let filter = gtk4::FileFilter::new();
    filter.set_name(Some(tr(
        locale,
        "图例图片 (*.svg, *.png, *.jpg, *.webp)",
        "Legend Images (*.svg, *.png, *.jpg, *.webp)",
    )));
    for pat in ["*.svg", "*.png", "*.jpg", "*.jpeg", "*.webp"] {
        filter.add_pattern(pat);
    }
    for mime in ["image/svg+xml", "image/png", "image/jpeg", "image/webp"] {
        filter.add_mime_type(mime);
    }

    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);

    let chooser = gtk4::FileDialog::builder()
        .title(tr(
            locale,
            "导入外部图例图片 / SVG",
            "Import Legend Image / SVG",
        ))
        .modal(true)
        .filters(&filters)
        .build();

    let state_weak = Rc::downgrade(st);
    chooser.open(Some(&win), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(st_ref) = state_weak.upgrade() else {
            return;
        };

        let file_name = file
            .path()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .or_else(|| file.basename().map(|b| b.to_string_lossy().into_owned()))
            .unwrap_or_default();

        let bytes_res: Result<Vec<u8>, String> = if let Some(path) = file.path() {
            read_bounded_local_legend_file(&path)
        } else {
            let max_bytes = i64::try_from(MAX_EXTERNAL_IMAGE_BYTES).unwrap_or(i64::MAX);
            let oversized = file
                .query_info(
                    "standard::size",
                    gio::FileQueryInfoFlags::NONE,
                    gio::Cancellable::NONE,
                )
                .ok()
                .filter(|info| info.has_attribute("standard::size"))
                .is_some_and(|info| info.size() > max_bytes);

            if oversized {
                Err(external_image_too_large_error())
            } else {
                file.load_contents(gio::Cancellable::NONE)
                    .map(|(bytes, _)| bytes.to_vec())
                    .map_err(|e| e.to_string())
            }
        };

        let raw_bytes = match bytes_res {
            Ok(b) => b,
            Err(err) => {
                show_toast(&st_ref.toast_weak, &err);
                return;
            }
        };

        match import_external_legend_bytes(&file_name, &raw_bytes) {
            Ok((clean_payload, img_type)) => {
                *st_ref.external_payload.borrow_mut() = Some((clean_payload, img_type));
                st_ref.surface_mode.set(PainterSurfaceMode::External);
                sync_surface_ui(&st_ref);
            }
            Err(err) => {
                show_toast(&st_ref.toast_weak, &err);
            }
        }
    });
}
