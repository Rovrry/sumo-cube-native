//! Cairo 54-sticker 2D unfolded cube net (`Cube2DNet`) with state-change-only redraws.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use gtk4::cairo;
use gtk4::prelude::*;
use sumo_core::{CubeColorPalette, CubeMode, CubeState, FaceColor};

const NET_LAYOUT: [(FaceColor, u8, u8); 6] = [
    (FaceColor::U, 1, 0),
    (FaceColor::L, 0, 1),
    (FaceColor::F, 1, 1),
    (FaceColor::R, 2, 1),
    (FaceColor::B, 3, 1),
    (FaceColor::D, 1, 2),
];

/// Single 3×3 face grid placed at `(grid_col, grid_row)` in the 4×3 unfolded cross net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetFaceGrid {
    pub face: FaceColor,
    pub grid_col: u8,
    pub grid_row: u8,
    pub stickers: [FaceColor; 9],
}

/// Extracts all 6 faces × 9 stickers (`54` cells total) in canonical cross layout (`U, L, F, R, B, D`).
pub fn extract_54_net_cells(state: &CubeState) -> [NetFaceGrid; 6] {
    NET_LAYOUT.map(|(face, grid_col, grid_row)| {
        let grid = state.face_grid(face);
        let mut stickers = [face; 9];
        for (dst, src) in stickers.iter_mut().zip(grid.iter()) {
            *dst = *src;
        }
        NetFaceGrid {
            face,
            grid_col,
            grid_row,
            stickers,
        }
    })
}

struct Cube2DNetInner {
    drawing_area: gtk4::DrawingArea,
    state: RefCell<(CubeState, CubeColorPalette)>,
    is_dark: Cell<bool>,
}

/// Interactive-free Cairo 54-sticker 2D net widget that redraws strictly on state/palette/theme changes.
#[derive(Clone)]
pub struct Cube2DNet {
    inner: Rc<Cube2DNetInner>,
}

impl Default for Cube2DNet {
    fn default() -> Self {
        Self::new()
    }
}

impl Cube2DNet {
    /// Creates a new `Cube2DNet` initialized to a solved canonical 3×3 cube.
    pub fn new() -> Self {
        let drawing_area = gtk4::DrawingArea::new();
        drawing_area.add_css_class("sumo-cube2d-net");
        drawing_area.set_hexpand(true);
        drawing_area.set_vexpand(false);
        drawing_area.set_content_width(240);
        drawing_area.set_content_height(126);
        drawing_area.set_size_request(200, 118);

        let inner = Rc::new(Cube2DNetInner {
            drawing_area: drawing_area.clone(),
            state: RefCell::new((
                CubeState::solved(CubeMode::Cube3x3),
                CubeColorPalette::canonical(),
            )),
            is_dark: Cell::new(false),
        });

        let inner_weak = Rc::downgrade(&inner);
        drawing_area.set_draw_func(move |_area, cr, width, height| {
            let Some(inner_ref) = inner_weak.upgrade() else {
                return;
            };
            let (cube_state, palette) = {
                let guard = inner_ref.state.borrow();
                (guard.0.clone(), guard.1.clone())
            };
            let is_dark = inner_ref.is_dark.get();
            draw_unfolded_net(
                cr,
                f64::from(width),
                f64::from(height),
                &cube_state,
                &palette,
                is_dark,
            );
        });

        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        drawing_area.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });

        Self { inner }
    }

    /// Returns the root GTK widget.
    pub fn widget(&self) -> gtk4::Widget {
        self.inner.drawing_area.clone().upcast()
    }

    /// Updates the displayed cube state and palette, queuing a Cairo redraw only on change.
    pub fn set_state(&self, state: &CubeState, palette: CubeColorPalette) {
        let changed = {
            let mut guard = self.inner.state.borrow_mut();
            if guard.0 == *state && guard.1 == palette {
                false
            } else {
                guard.0 = state.clone();
                guard.1 = palette;
                true
            }
        };
        if changed {
            self.inner.drawing_area.queue_draw();
        }
    }

    /// Updates light/dark stroke contrast, redrawing only if the theme flag changed.
    pub fn set_dark_mode(&self, is_dark: bool) {
        if self.inner.is_dark.replace(is_dark) != is_dark {
            self.inner.drawing_area.queue_draw();
        }
    }
}

fn draw_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let radius = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, y + h - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

fn draw_unfolded_net(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    state: &CubeState,
    palette: &CubeColorPalette,
    is_dark: bool,
) {
    if width <= 8.0 || height <= 8.0 {
        return;
    }

    let pad = 8.0;
    let face_gap = 6.0;
    let cell_gap = 1.8;

    let max_face_w = ((width - 2.0 * pad - 3.0 * face_gap) / 4.0).max(1.0);
    let max_face_h = ((height - 2.0 * pad - 2.0 * face_gap) / 3.0).max(1.0);
    let face_size = max_face_w.min(max_face_h);
    if face_size < 12.0 {
        return;
    }

    let net_w = face_size * 4.0 + face_gap * 3.0;
    let net_h = face_size * 3.0 + face_gap * 2.0;
    let origin_x = (width - net_w) * 0.5;
    let origin_y = (height - net_h) * 0.5;

    let n = usize::from(state.mode().size()).max(1);
    let sticker_size = ((face_size - cell_gap * (n.saturating_sub(1) as f64)) / n as f64).max(1.0);
    let corner_r = (sticker_size * 0.18).clamp(1.2, 4.0);

    let border_rgba = if is_dark {
        (0.95, 0.96, 0.98, 0.24)
    } else {
        (0.06, 0.09, 0.16, 0.28)
    };
    let plate_rgba = if is_dark {
        (0.10, 0.12, 0.16, 0.92)
    } else {
        (0.89, 0.91, 0.95, 0.90)
    };

    for &(face, col_idx, row_idx) in &NET_LAYOUT {
        let fx = origin_x + f64::from(col_idx) * (face_size + face_gap);
        let fy = origin_y + f64::from(row_idx) * (face_size + face_gap);

        draw_rounded_rect(
            cr,
            fx - 2.0,
            fy - 2.0,
            face_size + 4.0,
            face_size + 4.0,
            4.5,
        );
        cr.set_source_rgba(plate_rgba.0, plate_rgba.1, plate_rgba.2, plate_rgba.3);
        let _ = cr.fill();

        let grid = state.face_grid(face);
        for r in 0..n {
            for c in 0..n {
                let sticker_face = grid.get(r * n + c).copied().unwrap_or(face);
                let [red, green, blue] = palette.rgb(sticker_face);
                let sx = fx + (c as f64) * (sticker_size + cell_gap);
                let sy = fy + (r as f64) * (sticker_size + cell_gap);

                draw_rounded_rect(cr, sx, sy, sticker_size, sticker_size, corner_r);
                cr.set_source_rgb(
                    f64::from(red) / 255.0,
                    f64::from(green) / 255.0,
                    f64::from(blue) / 255.0,
                );
                let _ = cr.fill_preserve();

                cr.set_source_rgba(border_rgba.0, border_rgba.1, border_rgba.2, border_rgba.3);
                cr.set_line_width(0.9);
                let _ = cr.stroke();

                if n == 3 && r == 1 && c == 1 {
                    let luma =
                        0.299 * f64::from(red) + 0.587 * f64::from(green) + 0.114 * f64::from(blue);
                    if luma > 155.0 {
                        cr.set_source_rgba(0.06, 0.09, 0.16, 0.65);
                    } else {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                    }
                    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
                    cr.set_font_size((sticker_size * 0.52).clamp(7.0, 11.0));
                    let mut buf = [0u8; 4];
                    let txt = face.as_char().encode_utf8(&mut buf);
                    if let Ok(extents) = cr.text_extents(txt) {
                        let tx = sx + (sticker_size - extents.width()) * 0.5 - extents.x_bearing();
                        let ty = sy + (sticker_size - extents.height()) * 0.5 - extents.y_bearing();
                        cr.move_to(tx, ty);
                        let _ = cr.show_text(txt);
                    }
                }
            }
        }
    }
}
