//! XDG Base Directory path resolution and TOML configuration persistence.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sumo_core::analyzer::{AiApiProtocol, AiThinkingDepth, PauseThresholdMode};
use sumo_core::cube::color_scheme::get_valid_front_colors;
use sumo_core::{AppLocale, CubeMode, DomainParseError, TimerStartMode, WcaColorId};
use thiserror::Error;

use crate::theme::{AccentTheme, ThemeMode};

const APP_DIR_NAME: &str = "sumo-cube";
const DB_FILE_NAME: &str = "sumo.db";
const CONFIG_FILE_NAME: &str = "config.toml";

/// Errors produced when saving application configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("configuration I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("configuration serialization error: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Card grid density preset in the formula library workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CaseCardScale {
    Compact,
    #[default]
    Comfortable,
    Large,
}

impl CaseCardScale {
    /// All card scale presets in ascending order.
    pub const ALL: [CaseCardScale; 3] = [
        CaseCardScale::Compact,
        CaseCardScale::Comfortable,
        CaseCardScale::Large,
    ];

    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            CaseCardScale::Compact => "compact",
            CaseCardScale::Comfortable => "comfortable",
            CaseCardScale::Large => "large",
        }
    }
}

impl fmt::Display for CaseCardScale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CaseCardScale {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" => Ok(CaseCardScale::Compact),
            "comfortable" => Ok(CaseCardScale::Comfortable),
            "large" => Ok(CaseCardScale::Large),
            other => Err(DomainParseError {
                kind: "CaseCardScale",
                value: other.to_string(),
            }),
        }
    }
}

/// Standard XDG Base Directory paths for SuMo runtime storage and config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgPaths {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub db_path: PathBuf,
    pub config_path: PathBuf,
}

impl XdgPaths {
    /// Resolves XDG data, config, and cache locations without polluting `$HOME` root.
    pub fn resolve() -> Self {
        let home_fallback = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);

        let data_base = resolve_xdg_base("XDG_DATA_HOME", || home_fallback.join(".local/share"));
        let config_base = resolve_xdg_base("XDG_CONFIG_HOME", || home_fallback.join(".config"));
        let cache_base = resolve_xdg_base("XDG_CACHE_HOME", || home_fallback.join(".cache"));

        let data_dir = data_base.join(APP_DIR_NAME);
        let config_dir = config_base.join(APP_DIR_NAME);
        let cache_dir = cache_base.join(APP_DIR_NAME);

        let db_path = data_dir.join(DB_FILE_NAME);
        let config_path = config_dir.join(CONFIG_FILE_NAME);

        Self {
            data_dir,
            config_dir,
            cache_dir,
            db_path,
            config_path,
        }
    }
}

fn resolve_xdg_base(var_name: &str, fallback: impl FnOnce() -> PathBuf) -> PathBuf {
    match std::env::var_os(var_name) {
        Some(raw) if !raw.is_empty() => {
            let p = PathBuf::from(raw);
            if p.is_absolute() {
                p
            } else {
                fallback()
            }
        }
        _ => fallback(),
    }
}

const fn default_true() -> bool {
    true
}

const fn default_pause_threshold_ms() -> u64 {
    400
}

fn default_ai_preset_id() -> String {
    "deepseek".to_string()
}

fn default_ai_base_url() -> String {
    "https://api.deepseek.com/v1".to_string()
}

fn default_ai_model() -> String {
    "deepseek-chat".to_string()
}

const fn default_ai_protocol() -> AiApiProtocol {
    AiApiProtocol::OpenaiCompat
}

/// Non-secret AI solve coach settings persisted in `config.toml`.
///
/// API keys are strictly stored in Secret Service (`sumo_services::secrets`) and never serialized here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettingsConfig {
    pub enabled: bool,
    #[serde(default = "default_ai_preset_id")]
    pub preset_id: String,
    #[serde(default = "default_ai_protocol")]
    pub protocol: AiApiProtocol,
    #[serde(default = "default_ai_base_url")]
    pub base_url: String,
    #[serde(default = "default_ai_model")]
    pub model: String,
    pub thinking_depth: AiThinkingDepth,
    pub pause_threshold_mode: PauseThresholdMode,
    #[serde(default = "default_pause_threshold_ms")]
    pub custom_pause_threshold_ms: u64,
    pub allow_insecure_key_fallback: bool,
}

impl Default for AiSettingsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset_id: default_ai_preset_id(),
            protocol: default_ai_protocol(),
            base_url: default_ai_base_url(),
            model: default_ai_model(),
            thinking_depth: AiThinkingDepth::Off,
            pause_threshold_mode: PauseThresholdMode::Auto,
            custom_pause_threshold_ms: default_pause_threshold_ms(),
            allow_insecure_key_fallback: false,
        }
    }
}

/// Persistent user configuration serialized as TOML under `$XDG_CONFIG_HOME/sumo-cube/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme_mode: ThemeMode,
    pub accent_theme: AccentTheme,
    pub locale: AppLocale,
    pub case_card_scale: CaseCardScale,
    pub cube_mode: CubeMode,
    pub bottom_color: WcaColorId,
    pub front_color: WcaColorId,
    pub timer_start_mode: TimerStartMode,
    #[serde(default = "default_true")]
    pub stage_mask_auto: bool,
    #[serde(default)]
    pub ai: AiSettingsConfig,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default)]
    pub mascot_enabled: bool,
    #[serde(default)]
    pub reduce_transparency: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::Light,
            accent_theme: AccentTheme::Cobalt,
            locale: AppLocale::ZhCn,
            case_card_scale: CaseCardScale::Comfortable,
            cube_mode: CubeMode::Cube3x3,
            bottom_color: WcaColorId::White,
            front_color: WcaColorId::Green,
            timer_start_mode: TimerStartMode::Hold,
            stage_mask_auto: true,
            ai: AiSettingsConfig::default(),
            sound_enabled: true,
            mascot_enabled: false,
            reduce_transparency: false,
        }
    }
}

impl AppConfig {
    /// Loads configuration from `path`, falling back to [`AppConfig::default`] when missing or invalid.
    pub fn load_or_default(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut parsed: Self = toml::from_str(&raw).unwrap_or_default();
        parsed.sanitize_colors();
        parsed
    }

    /// Saves configuration atomically to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let mut sanitized = self.clone();
        sanitized.sanitize_colors();
        let body = toml::to_string_pretty(&sanitized)?;

        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(CONFIG_FILE_NAME);
        let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
        fs::write(&tmp_path, body)?;
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Io(err));
        }
        Ok(())
    }

    /// Ensures `front_color` is physically orthogonal/adjacent to `bottom_color`.
    pub fn sanitize_colors(&mut self) {
        let valid_fronts = get_valid_front_colors(self.bottom_color);
        if !valid_fronts.contains(&self.front_color) {
            self.front_color = valid_fronts[0];
        }
    }
}
