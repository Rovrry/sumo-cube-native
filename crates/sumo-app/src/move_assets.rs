//! Resolution and rasterization of bundled move-notation SVGs (`assets/cube-moves/`)
//! and custom per-token `letter_images` overrides.

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine as _;
use gtk4::{gdk, glib};
use sumo_core::{
    is_valid_move_token, resolve_canonical_move, CubeMode, ImageType, LetterImageRecord,
};

use crate::app_state::AppState;

/// Installed system asset path used by Debian/Linux packages.
pub const SYSTEM_MOVE_ASSETS_DIR: &str = "/usr/share/sumo-cube/assets/cube-moves";

/// Returns candidate `assets/cube-moves` directories in lookup priority order.
pub fn candidate_move_asset_dirs() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("assets").join("cube-moves"));
            candidates.push(
                exe_dir
                    .join("..")
                    .join("share")
                    .join("sumo-cube")
                    .join("assets")
                    .join("cube-moves"),
            );
        }
    }

    candidates.push(PathBuf::from("assets").join("cube-moves"));
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets")
            .join("cube-moves"),
    );
    candidates.push(PathBuf::from(SYSTEM_MOVE_ASSETS_DIR));

    candidates
}

/// Finds the first existing `assets/cube-moves` directory on disk.
pub fn resolve_move_assets_root() -> Option<PathBuf> {
    candidate_move_asset_dirs()
        .into_iter()
        .find(|dir| dir.is_dir())
}

/// Returns candidate SVG filenames for canonical `move_token` in `mode`.
///
/// In `CubeMode::Cube3x3`, lowercase wide moves (`r`, `l`, `u`, `d`, `f`, `b` with any suffix)
/// carry a `"双层"` suffix in the bundled asset pack (e.g. `r双层.svg`, `r2'双层.svg`).
pub fn candidate_svg_filenames(canonical_token: &str, mode: CubeMode) -> Vec<String> {
    if canonical_token.is_empty() {
        return Vec::new();
    }

    let is_3x3_wide = mode == CubeMode::Cube3x3
        && matches!(
            canonical_token.as_bytes().first(),
            Some(b'r' | b'l' | b'u' | b'd' | b'f' | b'b')
        );

    if is_3x3_wide {
        vec![
            format!("{canonical_token}双层.svg"),
            format!("{canonical_token}.svg"),
        ]
    } else {
        vec![format!("{canonical_token}.svg")]
    }
}

/// Resolves the on-disk SVG path for `raw_token` in `mode` using canonical normalization
/// (including `R'2 -> R2'`, `m -> M`, and 4x4 `2R -> MR` aliases).
pub fn resolve_move_svg_path(raw_token: &str, mode: CubeMode) -> Option<PathBuf> {
    resolve_move_svg_path_in_root(raw_token, mode, &resolve_move_assets_root()?)
}

/// Resolves the on-disk SVG path for `raw_token` under an explicit `root` directory.
pub fn resolve_move_svg_path_in_root(
    raw_token: &str,
    mode: CubeMode,
    root: &Path,
) -> Option<PathBuf> {
    let canonical = resolve_canonical_move(raw_token, mode);
    if !is_valid_move_token(&canonical, mode) {
        return None;
    }

    let mode_dir = root.join(mode.as_str());
    if !mode_dir.is_dir() {
        return None;
    }

    for filename in candidate_svg_filenames(&canonical, mode) {
        let candidate = mode_dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Ensures root `<svg>` declares a `viewBox` when `width`/`height` are present without one,
/// so `PixbufLoader::set_size` scales the move icon instead of clipping it.
pub fn normalize_svg_viewbox(raw_svg: &str) -> String {
    let lower = raw_svg.to_ascii_lowercase();
    let Some(svg_start) = lower.find("<svg") else {
        return raw_svg.to_string();
    };
    let Some(rel_end) = raw_svg[svg_start..].find('>') else {
        return raw_svg.to_string();
    };
    let tag_end = svg_start + rel_end;
    let open_tag = &raw_svg[svg_start..tag_end];
    if open_tag.to_ascii_lowercase().contains("viewbox=") {
        return raw_svg.to_string();
    }

    let width = extract_numeric_attr(open_tag, "width");
    let height = extract_numeric_attr(open_tag, "height");
    let (Some(w), Some(h)) = (width, height) else {
        return raw_svg.to_string();
    };
    if w <= 0.0 || h <= 0.0 {
        return raw_svg.to_string();
    }

    let mut out = String::with_capacity(raw_svg.len() + 32);
    out.push_str(&raw_svg[..tag_end]);
    out.push_str(&format!(" viewBox=\"0 0 {w} {h}\""));
    out.push_str(&raw_svg[tag_end..]);
    out
}

fn extract_numeric_attr(tag: &str, attr_name: &str) -> Option<f64> {
    let lower = tag.to_ascii_lowercase();
    for quote in ['"', '\''] {
        let pattern = format!("{attr_name}={quote}");
        if let Some(pos) = lower.find(&pattern) {
            let start = pos + pattern.len();
            let rest = &tag[start..];
            if let Some(end) = rest.find(quote) {
                let val = rest[..end].trim().trim_end_matches("px");
                if let Ok(parsed) = val.parse::<f64>() {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

/// Decodes a validated base64 `data:image/<type>;base64,...` URI into a [`gdk::Texture`].
pub fn decode_raster_data_uri_texture(uri: &str) -> Option<gdk::Texture> {
    let (_, payload) = uri.split_once(',')?;
    let compact: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let decoded = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(&compact))
        .ok()?;
    let bytes = glib::Bytes::from_owned(decoded);
    gdk::Texture::from_bytes(&bytes).ok()
}

/// Resolves and rasterizes a move icon texture via custom `letter_images` override or `assets/cube-moves/`.
///
/// SVG payloads are cached inside `AppState`'s 8 MiB LRU [`SvgTextureCache`].
pub fn render_move_icon_texture(
    state: &AppState,
    raw_token: &str,
    mode: CubeMode,
    custom_overrides: &[LetterImageRecord],
    size_px: i32,
) -> Option<gdk::Texture> {
    let canonical = resolve_canonical_move(raw_token, mode);
    if !is_valid_move_token(&canonical, mode) {
        return None;
    }

    if let Some(custom) = custom_overrides
        .iter()
        .find(|item| item.mode == mode && item.letter == canonical)
    {
        match custom.image_type {
            ImageType::Svg => {
                let normalized = normalize_svg_viewbox(&custom.image);
                return state.render_svg_texture(&normalized, size_px, size_px);
            }
            ImageType::Png | ImageType::Jpeg | ImageType::Webp => {
                if let Some(tex) = decode_raster_data_uri_texture(&custom.image) {
                    return Some(tex);
                }
            }
            ImageType::Empty => {}
        }
    }

    let path = resolve_move_svg_path(&canonical, mode)?;
    let raw_svg = fs::read_to_string(path).ok()?;
    let normalized = normalize_svg_viewbox(&raw_svg);
    state.render_svg_texture(&normalized, size_px, size_px)
}
