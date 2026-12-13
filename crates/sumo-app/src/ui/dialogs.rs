//! Shared UI helpers: bilingual copy helper, AlertDialog confirmations, image rendering,
//! and state jump coordination.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::color_scheme::{remap_svg_to_palette, CubeColorPalette};
use sumo_core::legend::svg_generator::{generate_blank_legend_svg, LegendTemplateVariant};
use sumo_core::{AppLocale, CubeMode, EntityType, ImageType};

use crate::app_state::{AppState, StateEvent};
use crate::move_assets::decode_raster_data_uri_texture;

/// Inline bilingual UI string selector (`zh-CN` / `en-US`).
pub const fn tr(locale: AppLocale, zh: &'static str, en: &'static str) -> &'static str {
    match locale {
        AppLocale::ZhCn => zh,
        AppLocale::EnUs => en,
    }
}

/// Removes all child widgets from a `gtk4::Box`.
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Displays a transient `adw::Toast` when the weak `ToastOverlay` is still alive.
pub fn show_toast(toast_weak: &glib::WeakRef<adw::ToastOverlay>, message: &str) {
    if let Some(overlay) = toast_weak.upgrade() {
        overlay.add_toast(adw::Toast::new(message));
    }
}

/// Wraps `content` in a dialog-local `adw::ToastOverlay`, sets it as `dialog`'s child,
/// and returns a weak reference so in-dialog validation/error toasts appear above the modal backdrop.
pub fn attach_dialog_toast_overlay(
    dialog: &adw::Dialog,
    content: &impl IsA<gtk4::Widget>,
) -> glib::WeakRef<adw::ToastOverlay> {
    let overlay = adw::ToastOverlay::new();
    overlay.set_child(Some(content));
    dialog.set_child(Some(&overlay));
    overlay.downgrade()
}

/// Presents a native libadwaita `adw::AlertDialog` for destructive actions.
pub fn present_destructive_confirm(
    parent: &impl IsA<gtk4::Widget>,
    heading: &str,
    body: &str,
    cancel_label: &str,
    confirm_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", cancel_label), ("confirm", confirm_label)]);
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let callback_slot = Rc::new(RefCell::new(Some(on_confirm)));
    dialog.choose(Some(parent), gtk4::gio::Cancellable::NONE, move |resp| {
        if resp == "confirm" {
            if let Some(cb) = callback_slot.borrow_mut().take() {
                cb();
            }
        }
    });
}

/// Renders a state's legend SVG (remapped to active 24-orientation WCA `palette`) or raster URI
/// into a bounded [`gdk::Texture`], falling back to a blank cube template on empty/invalid images.
pub fn render_state_image_texture(
    state: &AppState,
    image: &str,
    image_type: ImageType,
    mode: CubeMode,
    palette: &CubeColorPalette,
    size_px: i32,
) -> Option<gdk::Texture> {
    match image_type {
        ImageType::Svg if !image.trim().is_empty() => {
            let remapped = remap_svg_to_palette(image, palette);
            if let Some(tex) = state.render_svg_texture(&remapped, size_px, size_px) {
                return Some(tex);
            }
        }
        ImageType::Png | ImageType::Jpeg | ImageType::Webp if !image.trim().is_empty() => {
            if let Some(tex) = decode_raster_data_uri_texture(image) {
                return Some(tex);
            }
        }
        _ => {}
    }

    let fallback_svg = generate_blank_legend_svg(mode, LegendTemplateVariant::FullNet);
    let remapped = remap_svg_to_palette(&fallback_svg, palette);
    state.render_svg_texture(&remapped, size_px, size_px)
}

/// Jumps selection in `state` to `(mode, state_id)`, resolving the owning module and
/// preferring the module's built-in `"全部状态"` set (or first linked set) so the target
/// card is visible and highlighted in the grid.
pub fn jump_to_state_in_app(state: &AppState, mode: CubeMode, state_id: i64) -> Result<(), String> {
    let mut mode_changed = false;

    {
        let mut inner = state.borrow_mut();
        let target_state = inner
            .storage
            .get_state(state_id)
            .map_err(|err| err.to_string())?;
        let Some(record) = target_state else {
            return Err(format!("state {state_id} not found"));
        };
        let resolved_mode = record.cube_mode;
        let _ = mode; // Trust persisted state's mode if caller passed mismatched hint, or match.

        let sets = inner
            .storage
            .list_sets_for_state(state_id)
            .map_err(|err| err.to_string())?;

        // Prefer built-in "全部状态" set so the full module view is selected cleanly.
        let chosen_set = sets
            .iter()
            .find(|s| s.entity_type == EntityType::BuiltIn || s.name == "全部状态")
            .or_else(|| sets.first())
            .cloned();

        if inner.current_mode != resolved_mode {
            inner.current_mode = resolved_mode;
            inner.config.cube_mode = resolved_mode;
            mode_changed = true;
        }

        if let Some(set_rec) = chosen_set {
            inner.selected_module_id = Some(set_rec.module_id);
            inner.selected_set_id = set_rec.id;
            inner.selected_state_id = Some(state_id);
        } else {
            inner.sync_selection_defaults();
            inner.selected_state_id = Some(state_id);
        }
    }

    if mode_changed {
        state.save_config();
        state.notify(StateEvent::ModeChanged);
    }
    state.notify(StateEvent::SelectionChanged);
    Ok(())
}
