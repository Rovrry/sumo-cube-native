//! 2D cube legend SVG generator and shared geometric cell hitboxes for Cairo painting.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::cube::simulator::{CubeState, FaceColor, FaceDir};
use crate::cube::stage_mask::{is_sticker_visible_in_stage, CubeStageMask};
use crate::domain::CubeMode;
use crate::legend::svg_sanitizer::push_escaped_xml_attr;

const BLANK_GRAY_STICKER: &str = "#CBD5E1";
const STAGE_MASK_GRAY: &str = "#525E70";
const STROKE_COLOR: &str = "#1E293B";

/// Built-in interactive legend template projection variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LegendTemplateVariant {
    /// Top face `N×N` grid plus `4×N` top-row side bars (`B`, `F`, `L`, `R`).
    TopView,
    /// Isometric 3-face (`U`, `F`, `R`) view covering `3×N×N` stickers in a 120×120 viewBox.
    FullNet,
}

/// Geometric shape of an individual sticker cell in the canonical `120×120` coordinate space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LegendCellShape {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        rx: f64,
    },
    Polygon {
        points: [(f64, f64); 4],
    },
}

/// Clickable/paintable sticker hitbox metadata shared between SVG generation and Cairo rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegendCellHitbox {
    pub cell_id: String,
    pub face: FaceColor,
    pub shape: LegendCellShape,
    pub stroke_width: f64,
}

impl LegendCellHitbox {
    /// Returns `true` when `(px, py)` (in `0..120` SVG viewBox coordinates) lies inside this cell.
    pub fn contains_point(&self, px: f64, py: f64) -> bool {
        match &self.shape {
            LegendCellShape::Rect {
                x,
                y,
                width,
                height,
                ..
            } => px >= *x && px <= *x + *width && py >= *y && py <= *y + *height,
            LegendCellShape::Polygon { points } => point_in_convex_quad(px, py, points),
        }
    }

    /// Axis-aligned bounding box `(min_x, min_y, width, height)` in viewBox coordinates.
    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        match &self.shape {
            LegendCellShape::Rect {
                x,
                y,
                width,
                height,
                ..
            } => (*x, *y, *width, *height),
            LegendCellShape::Polygon { points } => {
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for &(x, y) in points {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                (min_x, min_y, max_x - min_x, max_y - min_y)
            }
        }
    }
}

/// Returns the ordered list of sticker hitboxes for `mode` and `variant` in `120×120` coordinates.
pub fn legend_template_hitboxes(
    mode: CubeMode,
    variant: LegendTemplateVariant,
) -> Vec<LegendCellHitbox> {
    match variant {
        LegendTemplateVariant::TopView => build_top_view_hitboxes(mode),
        LegendTemplateVariant::FullNet => build_iso_hitboxes(mode),
    }
}

/// Generates a blank neutral-gray SVG template (`120×120` viewBox) with `data-cell` attributes.
pub fn generate_blank_legend_svg(mode: CubeMode, variant: LegendTemplateVariant) -> String {
    render_legend_svg_from_hitboxes(mode, variant, |_| BLANK_GRAY_STICKER)
}

/// Generates an isometric (`U` + `F` + `R`) 2D legend SVG from a simulated [`CubeState`]
/// with cubie-identity [`CubeStageMask`] greying applied.
pub fn generate_legend_svg_from_state(
    state: &CubeState,
    mode: CubeMode,
    stage: CubeStageMask,
) -> String {
    generate_legend_svg_with_variant(state, mode, stage, LegendTemplateVariant::FullNet)
}

/// Generates a 2D legend SVG from a [`CubeState`] using either [`LegendTemplateVariant::TopView`]
/// or [`LegendTemplateVariant::FullNet`] with cubie-identity [`CubeStageMask`] greying applied.
pub fn generate_legend_svg_with_variant(
    state: &CubeState,
    mode: CubeMode,
    stage: CubeStageMask,
    variant: LegendTemplateVariant,
) -> String {
    let n = usize::from(mode.size());
    render_legend_svg_from_hitboxes(mode, variant, |hb| {
        pick_cell_fill(state, mode, n, stage, hb)
    })
}

/// Serializes a `120×120` legend SVG by evaluating `fill_for_cell` for each template hitbox.
pub fn render_legend_svg_from_hitboxes<'a, F>(
    mode: CubeMode,
    variant: LegendTemplateVariant,
    mut fill_for_cell: F,
) -> String
where
    F: FnMut(&LegendCellHitbox) -> &'a str,
{
    let hitboxes = legend_template_hitboxes(mode, variant);
    let mut out = String::with_capacity(hitboxes.len() * 120 + 96);
    out.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" width="120" height="120">"#,
    );

    let mut escaped_fill = String::new();
    for hb in &hitboxes {
        let fill = fill_for_cell(hb);
        escaped_fill.clear();
        push_escaped_xml_attr(fill, &mut escaped_fill);
        match &hb.shape {
            LegendCellShape::Rect {
                x,
                y,
                width,
                height,
                rx,
            } => {
                let _ = write!(
                    out,
                    r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{:.1}" fill="{}" stroke="{}" stroke-width="{:.2}" data-cell="{}"/>"#,
                    x,
                    y,
                    width,
                    height,
                    rx,
                    escaped_fill,
                    STROKE_COLOR,
                    hb.stroke_width,
                    hb.cell_id
                );
            }
            LegendCellShape::Polygon { points } => {
                let _ = write!(
                    out,
                    r#"<polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" fill="{}" stroke="{}" stroke-width="{:.2}" stroke-linejoin="round" data-cell="{}"/>"#,
                    points[0].0,
                    points[0].1,
                    points[1].0,
                    points[1].1,
                    points[2].0,
                    points[2].1,
                    points[3].0,
                    points[3].1,
                    escaped_fill,
                    STROKE_COLOR,
                    hb.stroke_width,
                    hb.cell_id
                );
            }
        }
    }

    out.push_str("</svg>");
    out
}

fn build_top_view_hitboxes(mode: CubeMode) -> Vec<LegendCellHitbox> {
    let n = usize::from(mode.size());
    let origin = 18.0_f64;
    let span = 84.0_f64;
    let step = span / (n as f64);
    let tile_size = step - 2.5;
    let bar_pad = 2.5;
    let bar_len = step - 5.0;
    let tile_rx = match mode {
        CubeMode::Cube2x2 => 5.0,
        CubeMode::Cube3x3 => 4.0,
        CubeMode::Cube4x4 => 3.0,
    };
    let tile_stroke = if mode == CubeMode::Cube4x4 { 1.3 } else { 1.8 };
    let bar_stroke = 1.2;

    let mut cells = Vec::with_capacity(n * n + 4 * n);

    for i in 0..n {
        let pos = origin + (i as f64) * step + bar_pad;
        cells.push(LegendCellHitbox {
            cell_id: format!("BT{i}"),
            face: FaceColor::B,
            shape: LegendCellShape::Rect {
                x: pos,
                y: 7.0,
                width: bar_len,
                height: 7.0,
                rx: 2.5,
            },
            stroke_width: bar_stroke,
        });
        cells.push(LegendCellHitbox {
            cell_id: format!("FT{i}"),
            face: FaceColor::F,
            shape: LegendCellShape::Rect {
                x: pos,
                y: 106.0,
                width: bar_len,
                height: 7.0,
                rx: 2.5,
            },
            stroke_width: bar_stroke,
        });
        cells.push(LegendCellHitbox {
            cell_id: format!("LT{i}"),
            face: FaceColor::L,
            shape: LegendCellShape::Rect {
                x: 7.0,
                y: pos,
                width: 7.0,
                height: bar_len,
                rx: 2.5,
            },
            stroke_width: bar_stroke,
        });
        cells.push(LegendCellHitbox {
            cell_id: format!("RT{i}"),
            face: FaceColor::R,
            shape: LegendCellShape::Rect {
                x: 106.0,
                y: pos,
                width: 7.0,
                height: bar_len,
                rx: 2.5,
            },
            stroke_width: bar_stroke,
        });
    }

    for r in 0..n {
        for c in 0..n {
            let idx = r * n + c;
            cells.push(LegendCellHitbox {
                cell_id: format!("U{idx}"),
                face: FaceColor::U,
                shape: LegendCellShape::Rect {
                    x: origin + (c as f64) * step + 1.25,
                    y: origin + (r as f64) * step + 1.25,
                    width: tile_size,
                    height: tile_size,
                    rx: tile_rx,
                },
                stroke_width: tile_stroke,
            });
        }
    }

    cells
}

fn iso_point_n(n: usize, u: usize, f: usize, r: usize) -> (f64, f64) {
    let scale = 3.0 / (n as f64);
    let uf = (u as f64) * scale;
    let ff = (f as f64) * scale;
    let rf = (r as f64) * scale;
    let x = 60.0 + (rf - ff) * 14.5;
    let y = 14.0 + (rf + ff) * 8.4 + uf * 16.5;
    (x, y)
}

fn build_iso_hitboxes(mode: CubeMode) -> Vec<LegendCellHitbox> {
    let n = usize::from(mode.size());
    let stroke_width = match mode {
        CubeMode::Cube2x2 => 1.6,
        CubeMode::Cube3x3 => 1.5,
        CubeMode::Cube4x4 => 1.15,
    };

    let mut cells = Vec::with_capacity(3 * n * n);

    // U face (+Y): row back->front, col left->right
    for row in 0..n {
        for col in 0..n {
            cells.push(LegendCellHitbox {
                cell_id: format!("U{}", row * n + col),
                face: FaceColor::U,
                shape: LegendCellShape::Polygon {
                    points: [
                        iso_point_n(n, 0, row, col),
                        iso_point_n(n, 0, row, col + 1),
                        iso_point_n(n, 0, row + 1, col + 1),
                        iso_point_n(n, 0, row + 1, col),
                    ],
                },
                stroke_width,
            });
        }
    }

    // F face (+Z): u top->bottom, col left->right
    for u in 0..n {
        for col in 0..n {
            cells.push(LegendCellHitbox {
                cell_id: format!("F{}", u * n + col),
                face: FaceColor::F,
                shape: LegendCellShape::Polygon {
                    points: [
                        iso_point_n(n, u, n, col),
                        iso_point_n(n, u, n, col + 1),
                        iso_point_n(n, u + 1, n, col + 1),
                        iso_point_n(n, u + 1, n, col),
                    ],
                },
                stroke_width,
            });
        }
    }

    // R face (+X): u top->bottom, col front->back
    for u in 0..n {
        for col in 0..n {
            let f_coord = n - col;
            cells.push(LegendCellHitbox {
                cell_id: format!("R{}", u * n + col),
                face: FaceColor::R,
                shape: LegendCellShape::Polygon {
                    points: [
                        iso_point_n(n, u, f_coord, n),
                        iso_point_n(n, u, f_coord - 1, n),
                        iso_point_n(n, u + 1, f_coord - 1, n),
                        iso_point_n(n, u + 1, f_coord, n),
                    ],
                },
                stroke_width,
            });
        }
    }

    cells
}

fn pick_cell_fill(
    state: &CubeState,
    mode: CubeMode,
    n: usize,
    stage: CubeStageMask,
    hb: &LegendCellHitbox,
) -> &'static str {
    let cubie_and_dir = if let Some(idx_str) = hb.cell_id.strip_prefix("BT") {
        idx_str
            .parse::<usize>()
            .ok()
            .filter(|&i| i < n)
            .and_then(|i| state.face_cubie(FaceColor::B, 0, n - 1 - i))
            .map(|c| (c, FaceDir::Nz))
    } else if let Some(idx_str) = hb.cell_id.strip_prefix("FT") {
        idx_str
            .parse::<usize>()
            .ok()
            .filter(|&i| i < n)
            .and_then(|i| state.face_cubie(FaceColor::F, 0, i))
            .map(|c| (c, FaceDir::Pz))
    } else if let Some(idx_str) = hb.cell_id.strip_prefix("LT") {
        idx_str
            .parse::<usize>()
            .ok()
            .filter(|&i| i < n)
            .and_then(|i| state.face_cubie(FaceColor::L, 0, i))
            .map(|c| (c, FaceDir::Nx))
    } else if let Some(idx_str) = hb.cell_id.strip_prefix("RT") {
        idx_str
            .parse::<usize>()
            .ok()
            .filter(|&i| i < n)
            .and_then(|i| state.face_cubie(FaceColor::R, 0, n - 1 - i))
            .map(|c| (c, FaceDir::Px))
    } else {
        let rest = hb
            .cell_id
            .get(1..)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&idx| idx < n * n);
        rest.and_then(|idx| {
            let row = idx / n;
            let col = idx % n;
            let face = hb.face;
            state
                .face_cubie(face, row, col)
                .map(|c| (c, FaceDir::from_face(face)))
        })
    };

    let Some((cubie, dir)) = cubie_and_dir else {
        return STAGE_MASK_GRAY;
    };
    let Some(sticker) = cubie.sticker(dir) else {
        return STAGE_MASK_GRAY;
    };
    if !is_sticker_visible_in_stage(cubie, sticker, mode, stage) {
        return STAGE_MASK_GRAY;
    }

    if stage == CubeStageMask::CrossTop {
        cross_on_top_canonical_hex(sticker)
    } else {
        sticker.canonical_hex()
    }
}

const fn cross_on_top_canonical_hex(face: FaceColor) -> &'static str {
    match face {
        FaceColor::U => FaceColor::D.canonical_hex(),
        FaceColor::D => FaceColor::U.canonical_hex(),
        FaceColor::F => FaceColor::F.canonical_hex(),
        FaceColor::B => FaceColor::B.canonical_hex(),
        FaceColor::R => FaceColor::L.canonical_hex(),
        FaceColor::L => FaceColor::R.canonical_hex(),
    }
}

fn cross2(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> f64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

fn point_in_convex_quad(px: f64, py: f64, pts: &[(f64, f64); 4]) -> bool {
    const EPS: f64 = 1e-9;
    let p = (px, py);
    let c0 = cross2(pts[0], pts[1], p);
    let c1 = cross2(pts[1], pts[2], p);
    let c2 = cross2(pts[2], pts[3], p);
    let c3 = cross2(pts[3], pts[0], p);

    let all_non_neg = c0 >= -EPS && c1 >= -EPS && c2 >= -EPS && c3 >= -EPS;
    let all_non_pos = c0 <= EPS && c1 <= EPS && c2 <= EPS && c3 <= EPS;
    all_non_neg || all_non_pos
}
