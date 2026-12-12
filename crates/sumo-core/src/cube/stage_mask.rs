//! Cubie-identity pedagogical stage masking shared by 2D legend generation and 3D rendering.

use serde::{Deserialize, Serialize};

use crate::cube::simulator::{outer_bound, Cubie, FaceColor};
use crate::domain::CubeMode;

/// Pedagogical focusing mask controlling which cubie stickers stay colored vs neutral gray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CubeStageMask {
    #[default]
    Full,
    CrossTop,
    CrossDaisy,
    FirstLayer,
    F2l,
    EoCross,
    Oll,
    CornersPerm,
    RouxBlocks,
    RouxCmll,
}

impl CubeStageMask {
    /// Canonical kebab-case identifier string.
    pub const fn as_str(self) -> &'static str {
        match self {
            CubeStageMask::Full => "full",
            CubeStageMask::CrossTop => "cross-top",
            CubeStageMask::CrossDaisy => "cross-daisy",
            CubeStageMask::FirstLayer => "first-layer",
            CubeStageMask::F2l => "f2l",
            CubeStageMask::EoCross => "eo-cross",
            CubeStageMask::Oll => "oll",
            CubeStageMask::CornersPerm => "corners-perm",
            CubeStageMask::RouxBlocks => "roux-blocks",
            CubeStageMask::RouxCmll => "roux-cmll",
        }
    }
}

/// Bilingual descriptive metadata for a [`CubeStageMask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageGoalMeta {
    pub zh: &'static str,
    pub en: &'static str,
    pub short_zh: &'static str,
    pub short_en: &'static str,
}

const META_CROSS_TOP: StageGoalMeta = StageGoalMeta {
    zh: "底面十字已达成（翻到底部 z2 进入第 2 步）",
    en: "Base Cross Complete (flip to bottom z2 for Step 2)",
    short_zh: "仅显示底面十字",
    short_en: "Cross Only",
};
const META_CROSS_DAISY: StageGoalMeta = StageGoalMeta {
    zh: "小花瓣已落入底面十字",
    en: "Daisy Petal Dropped into Base Cross",
    short_zh: "仅显示小花与十字",
    short_en: "Daisy Cross",
};
const META_FIRST_LAYER: StageGoalMeta = StageGoalMeta {
    zh: "底层十字与四角已达成",
    en: "First Layer Complete",
    short_zh: "仅显示底层",
    short_en: "1st Layer",
};
const META_F2L: StageGoalMeta = StageGoalMeta {
    zh: "前两层（F2L）已达成",
    en: "First Two Layers (F2L) Complete",
    short_zh: "仅显示前两层",
    short_en: "F2L Only",
};
const META_EO_CROSS: StageGoalMeta = StageGoalMeta {
    zh: "顶层十字（棱翻正）已达成",
    en: "Top Cross (Edge Orientation) Complete",
    short_zh: "仅显示前两层+顶棱",
    short_en: "F2L + Top EO",
};
const META_OLL: StageGoalMeta = StageGoalMeta {
    zh: "顶面全色（OLL）已达成",
    en: "Top Face Oriented (OLL)",
    short_zh: "仅显示前两层+顶色",
    short_en: "F2L + Top Color",
};
const META_CORNERS_PERM: StageGoalMeta = StageGoalMeta {
    zh: "顶层四角归位已达成",
    en: "Top Corners Permuted",
    short_zh: "聚焦顶层四角",
    short_en: "Top Corners",
};
const META_ROUX_BLOCKS: StageGoalMeta = StageGoalMeta {
    zh: "桥式左右 1×2×3 桥块已达成",
    en: "Roux First & Second Blocks Complete",
    short_zh: "仅显示左右桥块",
    short_en: "Roux Blocks",
};
const META_ROUX_CMLL: StageGoalMeta = StageGoalMeta {
    zh: "桥式顶角（CMLL）已达成",
    en: "Roux CMLL Complete",
    short_zh: "聚焦桥块+顶角",
    short_en: "Blocks + CMLL",
};
const META_FULL: StageGoalMeta = StageGoalMeta {
    zh: "六面完全复原",
    en: "Cube Fully Solved",
    short_zh: "全彩六面",
    short_en: "Full Colors",
};

/// Returns the bilingual goal metadata for `stage`.
pub const fn get_stage_goal_meta(stage: CubeStageMask) -> &'static StageGoalMeta {
    match stage {
        CubeStageMask::CrossTop => &META_CROSS_TOP,
        CubeStageMask::CrossDaisy => &META_CROSS_DAISY,
        CubeStageMask::FirstLayer => &META_FIRST_LAYER,
        CubeStageMask::F2l => &META_F2L,
        CubeStageMask::EoCross => &META_EO_CROSS,
        CubeStageMask::Oll => &META_OLL,
        CubeStageMask::CornersPerm => &META_CORNERS_PERM,
        CubeStageMask::RouxBlocks => &META_ROUX_BLOCKS,
        CubeStageMask::RouxCmll => &META_ROUX_CMLL,
        CubeStageMask::Full => &META_FULL,
    }
}

fn is_2x2_oll_code(raw_code: &str) -> bool {
    raw_code
        .strip_prefix("2X2-O")
        .and_then(|rest| rest.as_bytes().first())
        .is_some_and(u8::is_ascii_digit)
}

/// Resolves the pedagogical stage mask for a preset case or module name.
pub fn resolve_stage_mask_for_case(
    code: Option<&str>,
    preset_key: Option<&str>,
    module_name: Option<&str>,
    _mode: CubeMode,
) -> CubeStageMask {
    let raw_code_owned = code
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            preset_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|pk| pk.rsplit(':').next())
        })
        .unwrap_or("")
        .to_ascii_uppercase();
    let raw_code = raw_code_owned
        .strip_prefix("ROUX-")
        .filter(|rest| rest.starts_with("ROUX-"))
        .unwrap_or(&raw_code_owned);

    let mod_name = module_name.unwrap_or("").trim().to_ascii_uppercase();

    // 1. Specific preset code rules (highest precision)
    if raw_code.starts_with("LBL-105") {
        return CubeStageMask::CrossDaisy;
    }
    if matches!(raw_code, "LBL-101" | "LBL-102" | "LBL-103" | "LBL-104") {
        return CubeStageMask::CrossTop;
    }
    if raw_code.starts_with("LBL-2") {
        return CubeStageMask::FirstLayer;
    }
    if raw_code.starts_with("LBL-3") {
        return CubeStageMask::F2l;
    }
    if raw_code.starts_with("LBL-4") {
        return CubeStageMask::EoCross;
    }
    if raw_code.starts_with("LBL-5") {
        return CubeStageMask::Oll;
    }
    if raw_code.starts_with("LBL-6") {
        return CubeStageMask::CornersPerm;
    }
    if raw_code.starts_with("LBL-7") {
        return CubeStageMask::Full;
    }

    if raw_code.starts_with("F2L-") {
        return CubeStageMask::F2l;
    }
    if raw_code.starts_with("ZBLS-") {
        return CubeStageMask::EoCross;
    }
    if raw_code.starts_with("OLL-") || raw_code.starts_with("WV-") {
        return CubeStageMask::Oll;
    }
    if raw_code.starts_with("COLL-") {
        return CubeStageMask::CornersPerm;
    }
    if raw_code.starts_with("PLL-") || raw_code.starts_with("ZBLL-") {
        return CubeStageMask::Full;
    }

    if raw_code.starts_with("ROUX-B")
        || raw_code.starts_with("ROUX-FB")
        || raw_code.starts_with("ROUX-SB")
    {
        return CubeStageMask::RouxBlocks;
    }
    if raw_code.starts_with("ROUX-C") || raw_code.starts_with("ROUX-M") {
        return CubeStageMask::RouxCmll;
    }
    if raw_code.starts_with("ROUX-E") || raw_code.starts_with("ROUX-L") {
        return CubeStageMask::Full;
    }

    if is_2x2_oll_code(raw_code) || raw_code.starts_with("ORT-OLL") {
        return CubeStageMask::Oll;
    }
    if raw_code.starts_with("2X2-CLL")
        || raw_code.starts_with("CLL-")
        || raw_code.starts_with("2X2-PBL")
        || raw_code.starts_with("ORT-PBL")
    {
        return CubeStageMask::Full;
    }

    // 2. Fallback by module name for custom states inside built-in method modules
    if mod_name.contains("ZBLS") {
        return CubeStageMask::EoCross;
    }
    if mod_name.contains("COLL") {
        return CubeStageMask::CornersPerm;
    }
    if mod_name.contains("OLL") || mod_name.contains("WV") {
        return CubeStageMask::Oll;
    }
    if mod_name.contains("F2L") {
        return CubeStageMask::F2l;
    }
    if mod_name.contains("PLL") || mod_name.contains("ZBLL") {
        return CubeStageMask::Full;
    }

    CubeStageMask::Full
}

/// Pure cubie-identity visibility predicate across 2x2, 3x3, and 4x4 puzzles.
///
/// Uses the cubie's permanent solved home coordinates (`home_x, home_y, home_z`) and the
/// sticker's home color (`sticker`) so masking stays invariant through arbitrary rotations.
pub fn is_sticker_visible_in_stage(
    cubie: &Cubie,
    sticker: FaceColor,
    mode: CubeMode,
    stage: CubeStageMask,
) -> bool {
    if stage == CubeStageMask::Full {
        return true;
    }

    let hx = cubie.home_x;
    let hy = cubie.home_y;
    let hz = cubie.home_z;

    if mode == CubeMode::Cube2x2 {
        return match stage {
            CubeStageMask::Oll => hy < 0 || sticker == FaceColor::U,
            CubeStageMask::FirstLayer => hy < 0,
            _ => true,
        };
    }

    // Works uniformly for 3x3 (outer = 1, coords in {-1, 0, 1}) and
    // 4x4 (outer = 3, coords in {-3, -1, 1, 3}):
    // - 1 outer coordinate => face center
    // - 2 outer coordinates => edge / wing edge
    // - 3 outer coordinates => corner
    let outer = outer_bound(mode);
    let ax = hx.abs();
    let ay = hy.abs();
    let az = hz.abs();
    let outer_axes = usize::from(ax == outer) + usize::from(ay == outer) + usize::from(az == outer);

    let is_center = outer_axes == 1;
    let is_edge = outer_axes == 2;
    let is_corner = outer_axes == 3;

    if is_center {
        return true;
    }
    if outer_axes == 0 {
        return false;
    }

    match stage {
        CubeStageMask::Full => true,
        CubeStageMask::CrossTop => is_edge && hy == outer,
        CubeStageMask::CrossDaisy => is_edge && hy == -outer,
        CubeStageMask::FirstLayer => hy == -outer,
        CubeStageMask::F2l => hy < outer,
        CubeStageMask::EoCross => hy < outer || (is_edge && hy == outer && sticker == FaceColor::U),
        CubeStageMask::Oll => hy < outer || sticker == FaceColor::U,
        CubeStageMask::CornersPerm => {
            hy < outer || (hy == outer && (is_corner || (is_edge && sticker == FaceColor::U)))
        }
        CubeStageMask::RouxBlocks => ax == outer && hy < outer,
        CubeStageMask::RouxCmll => (ax == outer && hy < outer) || (is_corner && hy == outer),
    }
}
