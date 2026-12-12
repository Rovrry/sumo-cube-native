//! WCA 24-orientation bottom/front color scheme mapping, SVG hex remapping, and text color translation.

use crate::cube::simulator::FaceColor;
use crate::domain::{AppLocale, WcaColorId};

/// Physical metadata and canonical unit vector for each of the 6 WCA sticker colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WcaColorDef {
    pub id: WcaColorId,
    pub hex: &'static str,
    pub badge_hex: &'static str,
    pub rgb: [u8; 3],
    pub zh: &'static str,
    pub zh_full: &'static str,
    pub en: &'static str,
    pub opposite: WcaColorId,
    /// Unit normal vector in canonical WCA Western orientation (`U=Yellow, D=White, F=Green, R=Orange`).
    pub vec: [i8; 3],
}

const DEF_WHITE: WcaColorDef = WcaColorDef {
    id: WcaColorId::White,
    hex: "#F8FAFC",
    badge_hex: "#CBD5E1",
    rgb: [248, 250, 252],
    zh: "白",
    zh_full: "白色",
    en: "White",
    opposite: WcaColorId::Yellow,
    vec: [0, -1, 0],
};

const DEF_YELLOW: WcaColorDef = WcaColorDef {
    id: WcaColorId::Yellow,
    hex: "#FACC15",
    badge_hex: "#CA8A04",
    rgb: [250, 204, 21],
    zh: "黄",
    zh_full: "黄色",
    en: "Yellow",
    opposite: WcaColorId::White,
    vec: [0, 1, 0],
};

const DEF_GREEN: WcaColorDef = WcaColorDef {
    id: WcaColorId::Green,
    hex: "#22C55E",
    badge_hex: "#16A34A",
    rgb: [34, 197, 94],
    zh: "绿",
    zh_full: "绿色",
    en: "Green",
    opposite: WcaColorId::Blue,
    vec: [0, 0, 1],
};

const DEF_BLUE: WcaColorDef = WcaColorDef {
    id: WcaColorId::Blue,
    hex: "#3B82F6",
    badge_hex: "#2563EB",
    rgb: [59, 130, 246],
    zh: "蓝",
    zh_full: "蓝色",
    en: "Blue",
    opposite: WcaColorId::Green,
    vec: [0, 0, -1],
};

const DEF_ORANGE: WcaColorDef = WcaColorDef {
    id: WcaColorId::Orange,
    hex: "#F97316",
    badge_hex: "#EA580C",
    rgb: [249, 115, 22],
    zh: "橙",
    zh_full: "橙色",
    en: "Orange",
    opposite: WcaColorId::Red,
    vec: [1, 0, 0],
};

const DEF_RED: WcaColorDef = WcaColorDef {
    id: WcaColorId::Red,
    hex: "#EF4444",
    badge_hex: "#DC2626",
    rgb: [239, 68, 68],
    zh: "红",
    zh_full: "红色",
    en: "Red",
    opposite: WcaColorId::Orange,
    vec: [-1, 0, 0],
};

/// Returns the static [`WcaColorDef`] metadata for a [`WcaColorId`].
pub const fn wca_color_def(color: WcaColorId) -> &'static WcaColorDef {
    match color {
        WcaColorId::White => &DEF_WHITE,
        WcaColorId::Yellow => &DEF_YELLOW,
        WcaColorId::Green => &DEF_GREEN,
        WcaColorId::Blue => &DEF_BLUE,
        WcaColorId::Orange => &DEF_ORANGE,
        WcaColorId::Red => &DEF_RED,
    }
}

const FRONTS_WHITE: [WcaColorId; 4] = [
    WcaColorId::Green,
    WcaColorId::Red,
    WcaColorId::Blue,
    WcaColorId::Orange,
];
const FRONTS_YELLOW: [WcaColorId; 4] = [
    WcaColorId::Green,
    WcaColorId::Orange,
    WcaColorId::Blue,
    WcaColorId::Red,
];
const FRONTS_GREEN: [WcaColorId; 4] = [
    WcaColorId::White,
    WcaColorId::Red,
    WcaColorId::Yellow,
    WcaColorId::Orange,
];
const FRONTS_BLUE: [WcaColorId; 4] = [
    WcaColorId::White,
    WcaColorId::Orange,
    WcaColorId::Yellow,
    WcaColorId::Red,
];
const FRONTS_ORANGE: [WcaColorId; 4] = [
    WcaColorId::Green,
    WcaColorId::Yellow,
    WcaColorId::Blue,
    WcaColorId::White,
];
const FRONTS_RED: [WcaColorId; 4] = [
    WcaColorId::Green,
    WcaColorId::White,
    WcaColorId::Blue,
    WcaColorId::Yellow,
];

/// Returns the 4 physically adjacent WCA colors that can sit on Front (`F`) for `bottom`.
/// Index `0` is the idiomatic default Front color.
pub const fn get_valid_front_colors(bottom: WcaColorId) -> &'static [WcaColorId; 4] {
    match bottom {
        WcaColorId::White => &FRONTS_WHITE,
        WcaColorId::Yellow => &FRONTS_YELLOW,
        WcaColorId::Green => &FRONTS_GREEN,
        WcaColorId::Blue => &FRONTS_BLUE,
        WcaColorId::Orange => &FRONTS_ORANGE,
        WcaColorId::Red => &FRONTS_RED,
    }
}

/// Complete 6-face sticker color palette derived from a physically valid WCA cube orientation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CubeColorPalette {
    pub bottom: WcaColorId,
    pub top: WcaColorId,
    pub front: WcaColorId,
    pub back: WcaColorId,
    pub right: WcaColorId,
    pub left: WcaColorId,
    /// `true` iff canonical WCA CFOP orientation: White bottom, Yellow top, Green front, Orange right.
    pub is_canonical: bool,
    face_colors: [WcaColorId; 6],
}

impl CubeColorPalette {
    /// Canonical WCA CFOP orientation (White bottom, Yellow top, Green front, Orange right).
    pub const fn canonical() -> Self {
        Self {
            bottom: WcaColorId::White,
            top: WcaColorId::Yellow,
            front: WcaColorId::Green,
            back: WcaColorId::Blue,
            right: WcaColorId::Orange,
            left: WcaColorId::Red,
            is_canonical: true,
            face_colors: [
                WcaColorId::Yellow,
                WcaColorId::White,
                WcaColorId::Green,
                WcaColorId::Blue,
                WcaColorId::Orange,
                WcaColorId::Red,
            ],
        }
    }

    /// Flips this palette upside down (`z2` around Front-Back axis) so `top` and `bottom` swap
    /// while `front` remains unchanged (used for LBL Cross-on-Top visualization).
    pub fn flip_upside_down(&self) -> Self {
        build_color_palette(self.top, Some(self.front))
    }

    /// Active [`WcaColorId`] mapped onto canonical `face`.
    pub const fn color_id(&self, face: FaceColor) -> WcaColorId {
        self.face_colors[face.index()]
    }

    /// Active hex color (`#RRGGBB`) for `face`.
    pub const fn hex(&self, face: FaceColor) -> &'static str {
        wca_color_def(self.color_id(face)).hex
    }

    /// High-contrast badge hex for `face`.
    pub const fn badge_hex(&self, face: FaceColor) -> &'static str {
        wca_color_def(self.color_id(face)).badge_hex
    }

    /// RGB triplet `[r, g, b]` for `face`.
    pub const fn rgb(&self, face: FaceColor) -> [u8; 3] {
        wca_color_def(self.color_id(face)).rgb
    }

    /// Single-character Chinese color label for `face` (e.g. `"白"`).
    pub const fn label_zh(&self, face: FaceColor) -> &'static str {
        wca_color_def(self.color_id(face)).zh
    }

    /// English color label for `face` (e.g. `"White"`).
    pub const fn label_en(&self, face: FaceColor) -> &'static str {
        wca_color_def(self.color_id(face)).en
    }
}

impl Default for CubeColorPalette {
    fn default() -> Self {
        Self::canonical()
    }
}

const fn cross3(a: [i8; 3], b: [i8; 3]) -> [i8; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

const fn vec_to_wca_color(v: [i8; 3]) -> WcaColorId {
    match v {
        [0, -1, 0] => WcaColorId::White,
        [0, 1, 0] => WcaColorId::Yellow,
        [0, 0, 1] => WcaColorId::Green,
        [0, 0, -1] => WcaColorId::Blue,
        [1, 0, 0] => WcaColorId::Orange,
        [-1, 0, 0] => WcaColorId::Red,
        _ => WcaColorId::Orange,
    }
}

/// Resolves any of the 24 physically valid WCA cube orientations using right-handed `Top × Front = Right`.
/// Invalid `front` choices fall back to the idiomatic default front color for `bottom`.
pub fn build_color_palette(bottom: WcaColorId, front: Option<WcaColorId>) -> CubeColorPalette {
    let top = wca_color_def(bottom).opposite;
    let valid_fronts = get_valid_front_colors(bottom);
    let safe_front = match front {
        Some(f)
            if f == valid_fronts[0]
                || f == valid_fronts[1]
                || f == valid_fronts[2]
                || f == valid_fronts[3] =>
        {
            f
        }
        _ => valid_fronts[0],
    };
    let back = wca_color_def(safe_front).opposite;
    let right = vec_to_wca_color(cross3(
        wca_color_def(top).vec,
        wca_color_def(safe_front).vec,
    ));
    let left = wca_color_def(right).opposite;

    CubeColorPalette {
        bottom,
        top,
        front: safe_front,
        back,
        right,
        left,
        is_canonical: bottom == WcaColorId::White && safe_front == WcaColorId::Green,
        face_colors: [top, bottom, safe_front, back, right, left],
    }
}

const fn canonical_hex_to_face(hex7: &[u8]) -> Option<FaceColor> {
    if hex7.len() != 7 || hex7[0] != b'#' {
        return None;
    }
    if hex7.eq_ignore_ascii_case(b"#FACC15") {
        Some(FaceColor::U)
    } else if hex7.eq_ignore_ascii_case(b"#F8FAFC") {
        Some(FaceColor::D)
    } else if hex7.eq_ignore_ascii_case(b"#22C55E") {
        Some(FaceColor::F)
    } else if hex7.eq_ignore_ascii_case(b"#3B82F6") {
        Some(FaceColor::B)
    } else if hex7.eq_ignore_ascii_case(b"#F97316") {
        Some(FaceColor::R)
    } else if hex7.eq_ignore_ascii_case(b"#EF4444") {
        Some(FaceColor::L)
    } else {
        None
    }
}

const fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Atomically remaps the 6 canonical WCA sticker hexes inside `svg` in a single pass
/// so swapping colors (such as White and Yellow) never double-replaces.
pub fn remap_svg_to_palette(svg: &str, palette: &CubeColorPalette) -> String {
    if svg.is_empty() || palette.is_canonical {
        return svg.to_string();
    }

    let bytes = svg.as_bytes();
    let mut out = String::with_capacity(svg.len());
    let mut last_copied = 0;
    let mut i = 0;

    while i + 7 <= bytes.len() {
        if bytes[i] == b'#' {
            let at_end_boundary = i + 7 == bytes.len() || !is_ascii_word_byte(bytes[i + 7]);
            if at_end_boundary {
                if let Some(face) = canonical_hex_to_face(&bytes[i..i + 7]) {
                    // `bytes[i] == b'#'` and the 7-byte ASCII hex match guarantee valid UTF-8 boundaries.
                    out.push_str(&svg[last_copied..i]);
                    out.push_str(palette.hex(face));
                    i += 7;
                    last_copied = i;
                    continue;
                }
            }
        }
        i += 1;
    }

    out.push_str(&svg[last_copied..]);
    out
}

const PROTECTED_ZH_COMPOUNDS: [&str; 11] = [
    "空白", "黑白", "留白", "明白", "表白", "纯白", "白板", "蓝图", "蓝牙", "网红", "黄昏",
];

const ENGLISH_COLOR_WORDS: [(&str, FaceColor); 6] = [
    ("white", FaceColor::D),
    ("yellow", FaceColor::U),
    ("green", FaceColor::F),
    ("blue", FaceColor::B),
    ("orange", FaceColor::R),
    ("red", FaceColor::L),
];

fn match_english_color_word(rest: &str) -> Option<(usize, FaceColor)> {
    for (word, face) in ENGLISH_COLOR_WORDS {
        let len = word.len();
        if rest.len() >= len && rest.is_char_boundary(len) {
            let slice = &rest[..len];
            if slice.eq_ignore_ascii_case(word) {
                let after_ok = rest.len() == len || !is_ascii_word_byte(rest.as_bytes()[len]);
                if after_ok {
                    return Some((len, face));
                }
            }
        }
    }
    None
}

/// Atomically remaps Chinese and English cube sticker color terms inside descriptions/remarks
/// while preserving common non-cube Chinese compounds (such as `"空白"` and `"蓝牙"`).
pub fn remap_color_terms_in_text(
    text: &str,
    palette: &CubeColorPalette,
    _locale: AppLocale,
) -> String {
    if text.is_empty() || palette.is_canonical {
        return text.to_string();
    }

    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < text.len() {
        let rest = &text[i..];

        if let Some(phrase) = PROTECTED_ZH_COMPOUNDS
            .iter()
            .find(|&&p| rest.starts_with(p))
        {
            out.push_str(phrase);
            i += phrase.len();
            continue;
        }

        let prev_is_word = i > 0 && is_ascii_word_byte(bytes[i - 1]);
        if !prev_is_word {
            if let Some((word_len, face)) = match_english_color_word(rest) {
                let orig = &rest[..word_len];
                let target = palette.label_en(face);
                if orig.bytes().all(|b| b.is_ascii_uppercase()) {
                    out.push_str(&target.to_ascii_uppercase());
                } else if orig.as_bytes().first().is_some_and(u8::is_ascii_lowercase) {
                    out.push_str(&target.to_ascii_lowercase());
                } else {
                    out.push_str(target);
                }
                i += word_len;
                continue;
            }
        }

        if let Some(ch) = rest.chars().next() {
            let mapped = match ch {
                '白' => Some(palette.label_zh(FaceColor::D)),
                '黄' => Some(palette.label_zh(FaceColor::U)),
                '绿' => Some(palette.label_zh(FaceColor::F)),
                '蓝' => Some(palette.label_zh(FaceColor::B)),
                '橙' => Some(palette.label_zh(FaceColor::R)),
                '红' => Some(palette.label_zh(FaceColor::L)),
                _ => None,
            };
            if let Some(label) = mapped {
                out.push_str(label);
            } else {
                out.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

/// Returns `true` for LBL Step 1 Cross-on-Top cases (`LBL-101` .. `LBL-104`).
pub fn is_cross_on_top_case(code: Option<&str>, preset_key: Option<&str>) -> bool {
    let is_code = |s: &str| matches!(s, "LBL-101" | "LBL-102" | "LBL-103" | "LBL-104");
    if let Some(c) = code.map(str::trim) {
        if is_code(c) {
            return true;
        }
    }
    if let Some(pk) = preset_key.map(str::trim) {
        if let Some(suffix) = pk.rsplit(':').next() {
            return is_code(suffix);
        }
    }
    false
}

/// Returns `true` for LBL Step 1 Daisy Cross (`LBL-105`).
pub fn is_daisy_cross_case(code: Option<&str>, preset_key: Option<&str>) -> bool {
    code.map(str::trim) == Some("LBL-105") || preset_key.map(str::trim) == Some("cfop3x3:LBL-105")
}
