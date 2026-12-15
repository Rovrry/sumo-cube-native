//! Light/Dark appearance and 5-accent GTK4 CSS theme engine.

use std::cell::RefCell;
use std::fmt;
use std::str::FromStr;

use gtk4::gdk;
use libadwaita as adw;
use serde::{Deserialize, Serialize};
use sumo_core::{AppLocale, DomainParseError};

/// Base GTK4 workbench stylesheet embedded at compile time (100% compatible with GTK 4.14+).
pub const BASE_CSS: &str = include_str!("../../../assets/styles/base.css");

/// Progressive GTK 4.22+ native `backdrop-filter` Liquid Glass enhancement stylesheet.
///
/// Loaded dynamically at runtime only when `supports_native_backdrop_filter()` is `true`
/// and `reduce_transparency` is `false`, ensuring zero CSS parser warnings on GTK 4.14–4.20.
pub const GLASS_V422_CSS: &str = include_str!("../../../assets/styles/glass_v422.css");

/// Returns `true` when the runtime GTK4 library supports native CSS `backdrop-filter`
/// (`GskCopyNode` / `GskPasteNode`, introduced in GTK 4.22).
pub fn supports_native_backdrop_filter() -> bool {
    let major = gtk4::major_version();
    let minor = gtk4::minor_version();
    major > 4 || (major == 4 && minor >= 22)
}

/// Supported light/dark application appearance modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    /// All supported appearance modes.
    pub const ALL: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

    /// Canonical lowercase identifier (`"light"` or `"dark"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    /// Returns `true` when dark mode is active.
    pub const fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark)
    }

    /// Returns the toggled opposite mode.
    pub const fn toggled(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        }
    }
}

impl fmt::Display for ThemeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ThemeMode {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Ok(ThemeMode::Light),
            "dark" => Ok(ThemeMode::Dark),
            other => Err(DomainParseError {
                kind: "ThemeMode",
                value: other.to_string(),
            }),
        }
    }
}

/// Supported 5-accent color palettes calibrated for WCAG contrast in both light and dark modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AccentTheme {
    Mono,
    #[default]
    Cobalt,
    Teal,
    Indigo,
    Amber,
}

impl AccentTheme {
    /// All 5 supported accent themes in display order.
    pub const ALL: [AccentTheme; 5] = [
        AccentTheme::Mono,
        AccentTheme::Cobalt,
        AccentTheme::Teal,
        AccentTheme::Indigo,
        AccentTheme::Amber,
    ];

    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            AccentTheme::Mono => "mono",
            AccentTheme::Cobalt => "cobalt",
            AccentTheme::Teal => "teal",
            AccentTheme::Indigo => "indigo",
            AccentTheme::Amber => "amber",
        }
    }

    /// Localized display name for Settings UI.
    pub const fn label(self, locale: AppLocale) -> &'static str {
        match (self, locale) {
            (AccentTheme::Mono, AppLocale::ZhCn) => "极简黑白",
            (AccentTheme::Mono, AppLocale::EnUs) => "Monochrome",
            (AccentTheme::Cobalt, AppLocale::ZhCn) => "钴蓝",
            (AccentTheme::Cobalt, AppLocale::EnUs) => "Cobalt",
            (AccentTheme::Teal, AppLocale::ZhCn) => "青碧",
            (AccentTheme::Teal, AppLocale::EnUs) => "Teal",
            (AccentTheme::Indigo, AppLocale::ZhCn) => "靛紫",
            (AccentTheme::Indigo, AppLocale::EnUs) => "Indigo",
            (AccentTheme::Amber, AppLocale::ZhCn) => "琥珀",
            (AccentTheme::Amber, AppLocale::EnUs) => "Amber",
        }
    }
}

impl fmt::Display for AccentTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AccentTheme {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mono" => Ok(AccentTheme::Mono),
            "cobalt" => Ok(AccentTheme::Cobalt),
            "teal" => Ok(AccentTheme::Teal),
            "indigo" => Ok(AccentTheme::Indigo),
            "amber" => Ok(AccentTheme::Amber),
            other => Err(DomainParseError {
                kind: "AccentTheme",
                value: other.to_string(),
            }),
        }
    }
}

struct PaletteTokens {
    bg_canvas: &'static str,
    bg_sidebar: &'static str,
    bg_surface: &'static str,
    bg_surface_hover: &'static str,
    bg_surface_muted: &'static str,
    bg_hover: &'static str,
    border_subtle: &'static str,
    border_strong: &'static str,
    text_primary: &'static str,
    text_secondary: &'static str,
    text_muted: &'static str,
    accent: &'static str,
    accent_hover: &'static str,
    accent_fg: &'static str,
    accent_soft: &'static str,
    accent_border: &'static str,
    accent_glow: &'static str,
    focus_ring: &'static str,
    halo_1: &'static str,
    halo_2: &'static str,
    halo_3: &'static str,
    halo_corner: &'static str,
    glass_bg_top: &'static str,
    glass_bg_bottom: &'static str,
    glass_sidebar_top: &'static str,
    glass_sidebar_bottom: &'static str,
    glass_outer_ring: &'static str,
    glass_spec_top: &'static str,
    glass_spec_bottom: &'static str,
    glass_shadow_far: &'static str,
    glass_shadow_near: &'static str,
    lens_bg_top: &'static str,
    lens_bg_bottom: &'static str,
    lens_spec_top: &'static str,
    lens_shadow: &'static str,
    well_bg: &'static str,
    well_border: &'static str,
    card_highlight: &'static str,
    card_shadow_far: &'static str,
    card_shadow_near: &'static str,
    hud_bg_top: &'static str,
    hud_bg_bottom: &'static str,
    success_bg: &'static str,
    success_fg: &'static str,
    success_border: &'static str,
}

const fn resolve_tokens(
    accent: AccentTheme,
    is_dark: bool,
    reduce_transparency: bool,
) -> PaletteTokens {
    let (
        bg_canvas,
        bg_sidebar,
        bg_surface,
        bg_surface_hover,
        bg_surface_muted,
        bg_hover,
        border_subtle,
        border_strong,
        text_primary,
        text_secondary,
        text_muted,
    ) = match (accent, is_dark, reduce_transparency) {
        (AccentTheme::Mono, false, false) => (
            "#f0f1f4",
            "rgba(255, 255, 255, 0.76)",
            "rgba(255, 255, 255, 0.80)",
            "rgba(255, 255, 255, 0.92)",
            "rgba(238, 240, 244, 0.80)",
            "rgba(20, 22, 27, 0.06)",
            "rgba(15, 23, 42, 0.09)",
            "rgba(15, 23, 42, 0.18)",
            "#111318",
            "#3c414d",
            "#525866",
        ),
        (AccentTheme::Mono, false, true) => (
            "#f0f1f4",
            "#f9fafb",
            "#ffffff",
            "#ffffff",
            "#eceef2",
            "#e4e6ec",
            "rgba(15, 23, 42, 0.13)",
            "rgba(15, 23, 42, 0.24)",
            "#111318",
            "#3c414d",
            "#525866",
        ),
        (AccentTheme::Mono, true, false) => (
            "#0a0b0e",
            "rgba(22, 24, 30, 0.78)",
            "rgba(24, 26, 33, 0.80)",
            "rgba(32, 35, 44, 0.90)",
            "rgba(34, 37, 46, 0.76)",
            "rgba(255, 255, 255, 0.08)",
            "rgba(255, 255, 255, 0.09)",
            "rgba(255, 255, 255, 0.18)",
            "#f4f6fa",
            "#bcc1ce",
            "#949aa8",
        ),
        (AccentTheme::Mono, true, true) => (
            "#0a0b0e",
            "#15171d",
            "#191b22",
            "#21242e",
            "#242731",
            "#2c303c",
            "rgba(255, 255, 255, 0.13)",
            "rgba(255, 255, 255, 0.24)",
            "#f4f6fa",
            "#bcc1ce",
            "#949aa8",
        ),
        (AccentTheme::Teal, false, false) => (
            "#edf5f4",
            "rgba(255, 255, 255, 0.74)",
            "rgba(255, 255, 255, 0.78)",
            "rgba(255, 255, 255, 0.91)",
            "rgba(236, 244, 244, 0.78)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.085)",
            "rgba(15, 23, 42, 0.165)",
            "#14171f",
            "#3c4252",
            "#52596b",
        ),
        (AccentTheme::Indigo, false, false) => (
            "#f0f0f8",
            "rgba(255, 255, 255, 0.74)",
            "rgba(255, 255, 255, 0.78)",
            "rgba(255, 255, 255, 0.91)",
            "rgba(240, 241, 250, 0.78)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.085)",
            "rgba(15, 23, 42, 0.165)",
            "#14171f",
            "#3c4252",
            "#52596b",
        ),
        (AccentTheme::Amber, false, false) => (
            "#f6f2eb",
            "rgba(255, 255, 255, 0.75)",
            "rgba(255, 255, 255, 0.80)",
            "rgba(255, 255, 255, 0.92)",
            "rgba(246, 242, 235, 0.80)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.085)",
            "rgba(15, 23, 42, 0.165)",
            "#14171f",
            "#3c4252",
            "#52596b",
        ),
        (_, false, false) => (
            "#eef2f7",
            "rgba(255, 255, 255, 0.74)",
            "rgba(255, 255, 255, 0.78)",
            "rgba(255, 255, 255, 0.91)",
            "rgba(241, 244, 250, 0.78)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.085)",
            "rgba(15, 23, 42, 0.165)",
            "#14171f",
            "#3c4252",
            "#52596b",
        ),
        (_, false, true) => (
            "#eef2f7",
            "#f8fafd",
            "#ffffff",
            "#ffffff",
            "#eef1f7",
            "#e5e9f2",
            "rgba(15, 23, 42, 0.13)",
            "rgba(15, 23, 42, 0.23)",
            "#14171f",
            "#3c4252",
            "#52596b",
        ),
        (AccentTheme::Teal, true, false) => (
            "#091012",
            "rgba(20, 29, 34, 0.76)",
            "rgba(22, 30, 36, 0.78)",
            "rgba(30, 40, 48, 0.88)",
            "rgba(31, 41, 49, 0.74)",
            "rgba(255, 255, 255, 0.075)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.165)",
            "#f4f6fa",
            "#bcc2d0",
            "#939bad",
        ),
        (AccentTheme::Indigo, true, false) => (
            "#0c0c16",
            "rgba(24, 25, 39, 0.76)",
            "rgba(25, 26, 40, 0.78)",
            "rgba(33, 35, 52, 0.88)",
            "rgba(35, 37, 54, 0.74)",
            "rgba(255, 255, 255, 0.075)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.165)",
            "#f4f6fa",
            "#bcc2d0",
            "#939bad",
        ),
        (AccentTheme::Amber, true, false) => (
            "#120f0b",
            "rgba(32, 27, 22, 0.76)",
            "rgba(33, 28, 23, 0.78)",
            "rgba(42, 36, 30, 0.88)",
            "rgba(44, 38, 32, 0.74)",
            "rgba(255, 255, 255, 0.075)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.165)",
            "#f4f6fa",
            "#bcc2d0",
            "#939bad",
        ),
        (_, true, false) => (
            "#0c0e14",
            "rgba(24, 28, 38, 0.76)",
            "rgba(24, 27, 36, 0.78)",
            "rgba(31, 35, 46, 0.88)",
            "rgba(34, 38, 50, 0.74)",
            "rgba(255, 255, 255, 0.075)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.165)",
            "#f4f6fa",
            "#bcc2d0",
            "#939bad",
        ),
        (_, true, true) => (
            "#0c0e14",
            "#151821",
            "#191c25",
            "#222633",
            "#232734",
            "#2b3040",
            "rgba(255, 255, 255, 0.13)",
            "rgba(255, 255, 255, 0.24)",
            "#f4f6fa",
            "#bcc2d0",
            "#939bad",
        ),
    };

    // Calibrated WCAG >= 4.5:1 accent palette across all 10 Light/Dark combinations
    let (accent_hex, accent_hover, accent_fg, accent_soft, accent_border, accent_glow, focus_ring) =
        match (accent, is_dark) {
            (AccentTheme::Mono, false) => (
                "#14161b",
                "#262933",
                "#ffffff",
                "rgba(20, 22, 27, 0.09)",
                "rgba(20, 22, 27, 0.28)",
                "rgba(20, 22, 27, 0.16)",
                "rgba(20, 22, 27, 0.45)",
            ),
            (AccentTheme::Mono, true) => (
                "#f2f4f8",
                "#ffffff",
                "#0b0d12",
                "rgba(242, 244, 248, 0.14)",
                "rgba(242, 244, 248, 0.34)",
                "rgba(242, 244, 248, 0.22)",
                "rgba(242, 244, 248, 0.55)",
            ),
            (AccentTheme::Cobalt, false) => (
                "#0066d6",
                "#0054b5",
                "#ffffff",
                "rgba(0, 102, 214, 0.12)",
                "rgba(0, 102, 214, 0.34)",
                "rgba(0, 102, 214, 0.22)",
                "rgba(0, 102, 214, 0.55)",
            ),
            (AccentTheme::Cobalt, true) => (
                "#3b9eff",
                "#5eb0ff",
                "#061326",
                "rgba(59, 158, 255, 0.18)",
                "rgba(59, 158, 255, 0.42)",
                "rgba(59, 158, 255, 0.30)",
                "rgba(59, 158, 255, 0.65)",
            ),
            (AccentTheme::Teal, false) => (
                "#0b7d73",
                "#09665e",
                "#ffffff",
                "rgba(11, 125, 115, 0.12)",
                "rgba(11, 125, 115, 0.34)",
                "rgba(11, 125, 115, 0.22)",
                "rgba(11, 125, 115, 0.55)",
            ),
            (AccentTheme::Teal, true) => (
                "#2dd4bf",
                "#5eead4",
                "#05221f",
                "rgba(45, 212, 191, 0.17)",
                "rgba(45, 212, 191, 0.40)",
                "rgba(45, 212, 191, 0.28)",
                "rgba(45, 212, 191, 0.65)",
            ),
            (AccentTheme::Indigo, false) => (
                "#4b49c9",
                "#3d3bb0",
                "#ffffff",
                "rgba(75, 73, 201, 0.12)",
                "rgba(75, 73, 201, 0.34)",
                "rgba(75, 73, 201, 0.22)",
                "rgba(75, 73, 201, 0.55)",
            ),
            (AccentTheme::Indigo, true) => (
                "#8f8df8",
                "#a7a5fa",
                "#0d0c24",
                "rgba(143, 141, 248, 0.19)",
                "rgba(143, 141, 248, 0.42)",
                "rgba(143, 141, 248, 0.30)",
                "rgba(143, 141, 248, 0.65)",
            ),
            (AccentTheme::Amber, false) => (
                "#b45309",
                "#92400e",
                "#ffffff",
                "rgba(180, 83, 9, 0.12)",
                "rgba(180, 83, 9, 0.34)",
                "rgba(180, 83, 9, 0.22)",
                "rgba(180, 83, 9, 0.55)",
            ),
            (AccentTheme::Amber, true) => (
                "#fbbf24",
                "#fcd34d",
                "#1c1203",
                "rgba(251, 191, 36, 0.18)",
                "rgba(251, 191, 36, 0.42)",
                "rgba(251, 191, 36, 0.28)",
                "rgba(251, 191, 36, 0.65)",
            ),
        };

    // Layer 0 ambient mesh canvas soft radial halos
    let (halo_1, halo_2, halo_3, halo_corner) = match (accent, is_dark) {
        (AccentTheme::Mono, false) => (
            "rgba(30, 35, 48, 0.055)",
            "rgba(100, 108, 124, 0.055)",
            "rgba(160, 168, 182, 0.065)",
            "rgba(255, 255, 255, 0.85)",
        ),
        (AccentTheme::Mono, true) => (
            "rgba(226, 232, 240, 0.075)",
            "rgba(148, 163, 184, 0.055)",
            "rgba(100, 116, 139, 0.045)",
            "rgba(255, 255, 255, 0.04)",
        ),
        (AccentTheme::Cobalt, false) => (
            "rgba(0, 118, 255, 0.105)",
            "rgba(99, 155, 255, 0.075)",
            "rgba(148, 197, 255, 0.065)",
            "rgba(255, 255, 255, 0.88)",
        ),
        (AccentTheme::Cobalt, true) => (
            "rgba(10, 132, 255, 0.16)",
            "rgba(56, 130, 246, 0.10)",
            "rgba(99, 102, 241, 0.08)",
            "rgba(255, 255, 255, 0.04)",
        ),
        (AccentTheme::Teal, false) => (
            "rgba(13, 148, 136, 0.115)",
            "rgba(45, 212, 191, 0.075)",
            "rgba(56, 189, 248, 0.055)",
            "rgba(255, 255, 255, 0.88)",
        ),
        (AccentTheme::Teal, true) => (
            "rgba(20, 184, 166, 0.17)",
            "rgba(45, 212, 191, 0.10)",
            "rgba(14, 165, 233, 0.07)",
            "rgba(255, 255, 255, 0.04)",
        ),
        (AccentTheme::Indigo, false) => (
            "rgba(88, 86, 214, 0.115)",
            "rgba(129, 140, 248, 0.085)",
            "rgba(167, 139, 250, 0.065)",
            "rgba(255, 255, 255, 0.88)",
        ),
        (AccentTheme::Indigo, true) => (
            "rgba(122, 120, 240, 0.18)",
            "rgba(99, 102, 241, 0.12)",
            "rgba(167, 139, 250, 0.08)",
            "rgba(255, 255, 255, 0.04)",
        ),
        (AccentTheme::Amber, false) => (
            "rgba(217, 119, 6, 0.105)",
            "rgba(245, 158, 11, 0.075)",
            "rgba(251, 191, 36, 0.055)",
            "rgba(255, 255, 255, 0.88)",
        ),
        (AccentTheme::Amber, true) => (
            "rgba(245, 158, 11, 0.16)",
            "rgba(217, 119, 6, 0.10)",
            "rgba(251, 191, 36, 0.06)",
            "rgba(255, 255, 255, 0.04)",
        ),
    };

    // Layer 2 functional glass specular & elevation tokens
    let (
        glass_bg_top,
        glass_bg_bottom,
        glass_sidebar_top,
        glass_sidebar_bottom,
        glass_outer_ring,
        glass_spec_top,
        glass_spec_bottom,
        glass_shadow_far,
        glass_shadow_near,
        lens_bg_top,
        lens_bg_bottom,
        lens_spec_top,
        lens_shadow,
        well_bg,
        well_border,
        card_highlight,
        card_shadow_far,
        card_shadow_near,
        hud_bg_top,
        hud_bg_bottom,
        success_bg,
        success_fg,
        success_border,
    ) = match (is_dark, reduce_transparency) {
        (false, false) => (
            "rgba(255, 255, 255, 0.74)",
            "rgba(246, 249, 255, 0.58)",
            "rgba(255, 255, 255, 0.76)",
            "rgba(245, 248, 253, 0.62)",
            "rgba(15, 23, 42, 0.095)",
            "rgba(255, 255, 255, 0.96)",
            "rgba(15, 23, 42, 0.06)",
            "rgba(15, 23, 42, 0.09)",
            "rgba(15, 23, 42, 0.05)",
            "rgba(255, 255, 255, 0.96)",
            "rgba(244, 247, 255, 0.88)",
            "rgba(255, 255, 255, 1.0)",
            "rgba(15, 23, 42, 0.11)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.06)",
            "rgba(255, 255, 255, 0.92)",
            "rgba(15, 23, 42, 0.065)",
            "rgba(15, 23, 42, 0.04)",
            "rgba(255, 255, 255, 0.72)",
            "rgba(242, 246, 252, 0.56)",
            "rgba(22, 163, 74, 0.14)",
            "#146c35",
            "rgba(22, 163, 74, 0.30)",
        ),
        (false, true) => (
            "#ffffff",
            "#f5f7fb",
            "#fbfcfe",
            "#f3f6fb",
            "rgba(15, 23, 42, 0.15)",
            "rgba(255, 255, 255, 1.0)",
            "rgba(15, 23, 42, 0.08)",
            "rgba(15, 23, 42, 0.10)",
            "rgba(15, 23, 42, 0.06)",
            "#ffffff",
            "#f2f5fa",
            "rgba(255, 255, 255, 1.0)",
            "rgba(15, 23, 42, 0.14)",
            "#e8ecf4",
            "rgba(15, 23, 42, 0.10)",
            "rgba(255, 255, 255, 1.0)",
            "rgba(15, 23, 42, 0.07)",
            "rgba(15, 23, 42, 0.04)",
            "#fbfcfe",
            "#f2f5fa",
            "rgba(22, 163, 74, 0.16)",
            "#146c35",
            "rgba(22, 163, 74, 0.35)",
        ),
        (true, false) => (
            "rgba(34, 38, 50, 0.72)",
            "rgba(20, 23, 32, 0.60)",
            "rgba(28, 32, 43, 0.76)",
            "rgba(18, 21, 29, 0.66)",
            "rgba(255, 255, 255, 0.12)",
            "rgba(255, 255, 255, 0.22)",
            "rgba(0, 0, 0, 0.36)",
            "rgba(0, 0, 0, 0.46)",
            "rgba(0, 0, 0, 0.28)",
            "rgba(255, 255, 255, 0.19)",
            "rgba(255, 255, 255, 0.11)",
            "rgba(255, 255, 255, 0.28)",
            "rgba(0, 0, 0, 0.36)",
            "rgba(0, 0, 0, 0.28)",
            "rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.10)",
            "rgba(0, 0, 0, 0.34)",
            "rgba(0, 0, 0, 0.22)",
            "rgba(24, 28, 38, 0.74)",
            "rgba(14, 17, 24, 0.62)",
            "rgba(34, 197, 94, 0.18)",
            "#6ee7a8",
            "rgba(34, 197, 94, 0.36)",
        ),
        (true, true) => (
            "#222530",
            "#191c25",
            "#1c202a",
            "#151821",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.22)",
            "rgba(0, 0, 0, 0.42)",
            "rgba(0, 0, 0, 0.50)",
            "rgba(0, 0, 0, 0.30)",
            "#313647",
            "#272b39",
            "rgba(255, 255, 255, 0.28)",
            "rgba(0, 0, 0, 0.40)",
            "#12141c",
            "rgba(255, 255, 255, 0.10)",
            "rgba(255, 255, 255, 0.11)",
            "rgba(0, 0, 0, 0.38)",
            "rgba(0, 0, 0, 0.24)",
            "#1e222d",
            "#161922",
            "rgba(34, 197, 94, 0.20)",
            "#6ee7a8",
            "rgba(34, 197, 94, 0.40)",
        ),
    };

    PaletteTokens {
        bg_canvas,
        bg_sidebar,
        bg_surface,
        bg_surface_hover,
        bg_surface_muted,
        bg_hover,
        border_subtle,
        border_strong,
        text_primary,
        text_secondary,
        text_muted,
        accent: accent_hex,
        accent_hover,
        accent_fg,
        accent_soft,
        accent_border,
        accent_glow,
        focus_ring,
        halo_1,
        halo_2,
        halo_3,
        halo_corner,
        glass_bg_top,
        glass_bg_bottom,
        glass_sidebar_top,
        glass_sidebar_bottom,
        glass_outer_ring,
        glass_spec_top,
        glass_spec_bottom,
        glass_shadow_far,
        glass_shadow_near,
        lens_bg_top,
        lens_bg_bottom,
        lens_spec_top,
        lens_shadow,
        well_bg,
        well_border,
        card_highlight,
        card_shadow_far,
        card_shadow_near,
        hud_bg_top,
        hud_bg_bottom,
        success_bg,
        success_fg,
        success_border,
    }
}

/// Builds GTK4 `@define-color` token CSS for `(accent, is_dark)` with full transparency enabled.
pub fn build_accent_css(accent: AccentTheme, is_dark: bool) -> String {
    build_accent_css_with_options(accent, is_dark, false)
}

/// Builds GTK4 `@define-color` token CSS for `(accent, is_dark, reduce_transparency)`.
pub fn build_accent_css_with_options(
    accent: AccentTheme,
    is_dark: bool,
    reduce_transparency: bool,
) -> String {
    let t = resolve_tokens(accent, is_dark, reduce_transparency);
    format!(
        "/* SuMo Liquid Glass Theme: {accent} ({mode}, reduce_transparency={reduce_transparency}) */\n\
         @define-color sumo_bg_canvas {bg_canvas};\n\
         @define-color sumo_bg_sidebar {bg_sidebar};\n\
         @define-color sumo_bg_surface {bg_surface};\n\
         @define-color sumo_bg_surface_hover {bg_surface_hover};\n\
         @define-color sumo_bg_surface_muted {bg_surface_muted};\n\
         @define-color sumo_bg_hover {bg_hover};\n\
         @define-color sumo_border_subtle {border_subtle};\n\
         @define-color sumo_border_strong {border_strong};\n\
         @define-color sumo_text_primary {text_primary};\n\
         @define-color sumo_text_secondary {text_secondary};\n\
         @define-color sumo_text_muted {text_muted};\n\
         @define-color sumo_accent {accent_hex};\n\
         @define-color sumo_accent_hover {accent_hover};\n\
         @define-color sumo_accent_fg {accent_fg};\n\
         @define-color sumo_accent_soft {accent_soft};\n\
         @define-color sumo_accent_border {accent_border};\n\
         @define-color sumo_accent_glow {accent_glow};\n\
         @define-color sumo_focus_ring {focus_ring};\n\
         @define-color sumo_halo_1 {halo_1};\n\
         @define-color sumo_halo_2 {halo_2};\n\
         @define-color sumo_halo_3 {halo_3};\n\
         @define-color sumo_halo_corner {halo_corner};\n\
         @define-color sumo_glass_bg_top {glass_bg_top};\n\
         @define-color sumo_glass_bg_bottom {glass_bg_bottom};\n\
         @define-color sumo_glass_sidebar_top {glass_sidebar_top};\n\
         @define-color sumo_glass_sidebar_bottom {glass_sidebar_bottom};\n\
         @define-color sumo_glass_outer_ring {glass_outer_ring};\n\
         @define-color sumo_glass_spec_top {glass_spec_top};\n\
         @define-color sumo_glass_spec_bottom {glass_spec_bottom};\n\
         @define-color sumo_glass_shadow_far {glass_shadow_far};\n\
         @define-color sumo_glass_shadow_near {glass_shadow_near};\n\
         @define-color sumo_lens_bg_top {lens_bg_top};\n\
         @define-color sumo_lens_bg_bottom {lens_bg_bottom};\n\
         @define-color sumo_lens_spec_top {lens_spec_top};\n\
         @define-color sumo_lens_shadow {lens_shadow};\n\
         @define-color sumo_well_bg {well_bg};\n\
         @define-color sumo_well_border {well_border};\n\
         @define-color sumo_card_highlight {card_highlight};\n\
         @define-color sumo_card_shadow_far {card_shadow_far};\n\
         @define-color sumo_card_shadow_near {card_shadow_near};\n\
         @define-color sumo_hud_bg_top {hud_bg_top};\n\
         @define-color sumo_hud_bg_bottom {hud_bg_bottom};\n\
         @define-color sumo_success_bg {success_bg};\n\
         @define-color sumo_success_fg {success_fg};\n\
         @define-color sumo_success_border {success_border};\n\
         @define-color accent_color {accent_hex};\n\
         @define-color accent_bg_color {accent_hex};\n\
         @define-color accent_fg_color {accent_fg};\n",
        mode = if is_dark { "dark" } else { "light" },
        bg_canvas = t.bg_canvas,
        bg_sidebar = t.bg_sidebar,
        bg_surface = t.bg_surface,
        bg_surface_hover = t.bg_surface_hover,
        bg_surface_muted = t.bg_surface_muted,
        bg_hover = t.bg_hover,
        border_subtle = t.border_subtle,
        border_strong = t.border_strong,
        text_primary = t.text_primary,
        text_secondary = t.text_secondary,
        text_muted = t.text_muted,
        accent_hex = t.accent,
        accent_hover = t.accent_hover,
        accent_fg = t.accent_fg,
        accent_soft = t.accent_soft,
        accent_border = t.accent_border,
        accent_glow = t.accent_glow,
        focus_ring = t.focus_ring,
        halo_1 = t.halo_1,
        halo_2 = t.halo_2,
        halo_3 = t.halo_3,
        halo_corner = t.halo_corner,
        glass_bg_top = t.glass_bg_top,
        glass_bg_bottom = t.glass_bg_bottom,
        glass_sidebar_top = t.glass_sidebar_top,
        glass_sidebar_bottom = t.glass_sidebar_bottom,
        glass_outer_ring = t.glass_outer_ring,
        glass_spec_top = t.glass_spec_top,
        glass_spec_bottom = t.glass_spec_bottom,
        glass_shadow_far = t.glass_shadow_far,
        glass_shadow_near = t.glass_shadow_near,
        lens_bg_top = t.lens_bg_top,
        lens_bg_bottom = t.lens_bg_bottom,
        lens_spec_top = t.lens_spec_top,
        lens_shadow = t.lens_shadow,
        well_bg = t.well_bg,
        well_border = t.well_border,
        card_highlight = t.card_highlight,
        card_shadow_far = t.card_shadow_far,
        card_shadow_near = t.card_shadow_near,
        hud_bg_top = t.hud_bg_top,
        hud_bg_bottom = t.hud_bg_bottom,
        success_bg = t.success_bg,
        success_fg = t.success_fg,
        success_border = t.success_border,
    )
}

struct ThemeProviders {
    _base: gtk4::CssProvider,
    accent: gtk4::CssProvider,
    glass_v422: gtk4::CssProvider,
}

thread_local! {
    static THEME_PROVIDERS: RefCell<Option<ThemeProviders>> = const { RefCell::new(None) };
}

/// Applies `theme` via `adw::StyleManager` and hot-reloads the accent + base + optional GTK 4.22 glass CSS providers.
///
/// Safe to call before GTK initialization or in headless environments without a display.
pub fn apply_theme(theme: ThemeMode, accent: AccentTheme) {
    apply_theme_with_options(theme, accent, false);
}

/// Applies `theme`, `accent`, and `reduce_transparency` across `adw::StyleManager` and GTK4 CSS providers.
pub fn apply_theme_with_options(theme: ThemeMode, accent: AccentTheme, reduce_transparency: bool) {
    if !gtk4::is_initialized() {
        return;
    }

    let style_manager = adw::StyleManager::default();
    let scheme = match theme {
        ThemeMode::Light => adw::ColorScheme::ForceLight,
        ThemeMode::Dark => adw::ColorScheme::ForceDark,
    };
    style_manager.set_color_scheme(scheme);

    let Some(display) = gdk::Display::default() else {
        return;
    };

    let accent_css = build_accent_css_with_options(accent, theme.is_dark(), reduce_transparency);
    let glass_css = if supports_native_backdrop_filter() && !reduce_transparency {
        GLASS_V422_CSS
    } else {
        ""
    };

    THEME_PROVIDERS.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(providers) = guard.as_ref() {
            providers.accent.load_from_string(&accent_css);
            providers.glass_v422.load_from_string(glass_css);
        } else {
            let accent_provider = gtk4::CssProvider::new();
            accent_provider.load_from_string(&accent_css);

            let base_provider = gtk4::CssProvider::new();
            base_provider.load_from_string(BASE_CSS);

            let glass_provider = gtk4::CssProvider::new();
            glass_provider.load_from_string(glass_css);

            gtk4::style_context_add_provider_for_display(
                &display,
                &accent_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_add_provider_for_display(
                &display,
                &base_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            gtk4::style_context_add_provider_for_display(
                &display,
                &glass_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
            );

            *guard = Some(ThemeProviders {
                _base: base_provider,
                accent: accent_provider,
                glass_v422: glass_provider,
            });
        }
    });
}
