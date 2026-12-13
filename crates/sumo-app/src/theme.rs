//! Light/Dark appearance and 5-accent GTK4 CSS theme engine.

use std::cell::RefCell;
use std::fmt;
use std::str::FromStr;

use gtk4::gdk;
use libadwaita as adw;
use serde::{Deserialize, Serialize};
use sumo_core::{AppLocale, DomainParseError};

/// Base GTK4 workbench stylesheet embedded at compile time.
pub const BASE_CSS: &str = include_str!("../../../assets/styles/base.css");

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
    focus_ring: &'static str,
}

const fn resolve_tokens(accent: AccentTheme, is_dark: bool) -> PaletteTokens {
    let (
        bg_canvas,
        bg_sidebar,
        bg_surface,
        bg_surface_muted,
        bg_hover,
        border_subtle,
        border_strong,
        text_primary,
        text_secondary,
        text_muted,
    ) = match (accent, is_dark) {
        (AccentTheme::Mono, false) => (
            "#f5f5f5",
            "#eeeeee",
            "#ffffff",
            "#f0f0f0",
            "#e5e5e5",
            "rgba(0, 0, 0, 0.09)",
            "rgba(0, 0, 0, 0.20)",
            "#0a0a0a",
            "#404040",
            "#666666",
        ),
        (AccentTheme::Mono, true) => (
            "#0c0c0e",
            "#121215",
            "#18181c",
            "#222228",
            "#2a2a32",
            "rgba(255, 255, 255, 0.09)",
            "rgba(255, 255, 255, 0.20)",
            "#fafafa",
            "#c8c8d0",
            "#9898a2",
        ),
        (_, false) => (
            "#f5f5f7",
            "#efeff2",
            "#ffffff",
            "#f2f2f6",
            "#e8e8ee",
            "rgba(15, 23, 42, 0.085)",
            "rgba(15, 23, 42, 0.17)",
            "#1d1d1f",
            "#4a4a52",
            "#63636c",
        ),
        (_, true) => (
            "#111215",
            "#16171b",
            "#1c1d22",
            "#24262d",
            "#2c2f38",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.17)",
            "#f5f5f7",
            "#b8bac4",
            "#8e919e",
        ),
    };

    let (accent_hex, accent_hover, accent_fg, accent_soft, focus_ring) = match (accent, is_dark) {
        (AccentTheme::Mono, false) => (
            "#111111",
            "#262626",
            "#ffffff",
            "rgba(17, 17, 17, 0.09)",
            "rgba(17, 17, 17, 0.45)",
        ),
        (AccentTheme::Mono, true) => (
            "#f5f5f7",
            "#e4e4e7",
            "#0c0c0e",
            "rgba(245, 245, 247, 0.14)",
            "rgba(245, 245, 247, 0.55)",
        ),
        (AccentTheme::Cobalt, false) => (
            "#007aff",
            "#0062cc",
            "#ffffff",
            "rgba(0, 122, 255, 0.12)",
            "rgba(0, 122, 255, 0.55)",
        ),
        (AccentTheme::Cobalt, true) => (
            "#0a84ff",
            "#3399ff",
            "#ffffff",
            "rgba(10, 132, 255, 0.18)",
            "rgba(10, 132, 255, 0.65)",
        ),
        (AccentTheme::Teal, false) => (
            "#0d9488",
            "#0f766e",
            "#ffffff",
            "rgba(13, 148, 136, 0.13)",
            "rgba(13, 148, 136, 0.55)",
        ),
        (AccentTheme::Teal, true) => (
            "#14b8a6",
            "#2dd4bf",
            "#082f2c",
            "rgba(20, 184, 166, 0.18)",
            "rgba(20, 184, 166, 0.65)",
        ),
        (AccentTheme::Indigo, false) => (
            "#5856d6",
            "#4644ba",
            "#ffffff",
            "rgba(88, 86, 214, 0.13)",
            "rgba(88, 86, 214, 0.55)",
        ),
        (AccentTheme::Indigo, true) => (
            "#7a78f0",
            "#908ef5",
            "#ffffff",
            "rgba(122, 120, 240, 0.20)",
            "rgba(122, 120, 240, 0.65)",
        ),
        (AccentTheme::Amber, false) => (
            "#d97706",
            "#b45309",
            "#ffffff",
            "rgba(217, 119, 6, 0.14)",
            "rgba(217, 119, 6, 0.55)",
        ),
        (AccentTheme::Amber, true) => (
            "#f59e0b",
            "#fbbf24",
            "#1c1203",
            "rgba(245, 158, 11, 0.18)",
            "rgba(245, 158, 11, 0.65)",
        ),
    };

    PaletteTokens {
        bg_canvas,
        bg_sidebar,
        bg_surface,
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
        focus_ring,
    }
}

/// Builds GTK4 `@define-color` token CSS for `(accent, is_dark)`.
pub fn build_accent_css(accent: AccentTheme, is_dark: bool) -> String {
    let t = resolve_tokens(accent, is_dark);
    format!(
        "/* SuMo Theme: {accent} ({mode}) */\n\
         @define-color sumo_bg_canvas {bg_canvas};\n\
         @define-color sumo_bg_sidebar {bg_sidebar};\n\
         @define-color sumo_bg_surface {bg_surface};\n\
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
         @define-color sumo_focus_ring {focus_ring};\n\
         @define-color accent_color {accent_hex};\n\
         @define-color accent_bg_color {accent_hex};\n\
         @define-color accent_fg_color {accent_fg};\n",
        mode = if is_dark { "dark" } else { "light" },
        bg_canvas = t.bg_canvas,
        bg_sidebar = t.bg_sidebar,
        bg_surface = t.bg_surface,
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
        focus_ring = t.focus_ring,
    )
}

struct ThemeProviders {
    _base: gtk4::CssProvider,
    accent: gtk4::CssProvider,
}

thread_local! {
    static THEME_PROVIDERS: RefCell<Option<ThemeProviders>> = const { RefCell::new(None) };
}

/// Applies `theme` via `adw::StyleManager` and hot-reloads the accent + base GTK4 CSS providers.
///
/// Safe to call before GTK initialization or in headless environments without a display.
pub fn apply_theme(theme: ThemeMode, accent: AccentTheme) {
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

    let accent_css = build_accent_css(accent, theme.is_dark());
    THEME_PROVIDERS.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(providers) = guard.as_ref() {
            providers.accent.load_from_string(&accent_css);
        } else {
            let accent_provider = gtk4::CssProvider::new();
            accent_provider.load_from_string(&accent_css);

            let base_provider = gtk4::CssProvider::new();
            base_provider.load_from_string(BASE_CSS);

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

            *guard = Some(ThemeProviders {
                _base: base_provider,
                accent: accent_provider,
            });
        }
    });
}
