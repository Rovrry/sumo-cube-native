//! Core domain models, enums, database record DTOs, and preset schemas.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned when parsing a domain enum from a string representation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {kind} value: \"{value}\"")]
pub struct DomainParseError {
    pub kind: &'static str,
    pub value: String,
}

/// Supported cube puzzle dimensions.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
pub enum CubeMode {
    #[serde(rename = "2x2")]
    Cube2x2,
    #[default]
    #[serde(rename = "3x3")]
    Cube3x3,
    #[serde(rename = "4x4")]
    Cube4x4,
}

impl CubeMode {
    /// All supported cube modes in ascending order.
    pub const ALL: [CubeMode; 3] = [CubeMode::Cube2x2, CubeMode::Cube3x3, CubeMode::Cube4x4];

    /// Canonical string identifier (`"2x2"`, `"3x3"`, `"4x4"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            CubeMode::Cube2x2 => "2x2",
            CubeMode::Cube3x3 => "3x3",
            CubeMode::Cube4x4 => "4x4",
        }
    }

    /// Puzzle edge dimension (`2`, `3`, or `4`).
    pub const fn size(self) -> u8 {
        match self {
            CubeMode::Cube2x2 => 2,
            CubeMode::Cube3x3 => 3,
            CubeMode::Cube4x4 => 4,
        }
    }
}

impl fmt::Display for CubeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CubeMode {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "2x2" => Ok(CubeMode::Cube2x2),
            "3x3" => Ok(CubeMode::Cube3x3),
            "4x4" => Ok(CubeMode::Cube4x4),
            other => Err(DomainParseError {
                kind: "CubeMode",
                value: other.to_string(),
            }),
        }
    }
}

/// Grip / starting hand posture annotation on an algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum GripHand {
    #[serde(rename = "top")]
    Top,
    #[serde(rename = "middle")]
    Middle,
    #[serde(rename = "bottom")]
    Bottom,
    #[default]
    #[serde(rename = "")]
    None,
}

impl GripHand {
    /// Canonical serialized identifier (`"top"`, `"middle"`, `"bottom"`, or `""`).
    pub const fn as_str(self) -> &'static str {
        match self {
            GripHand::Top => "top",
            GripHand::Middle => "middle",
            GripHand::Bottom => "bottom",
            GripHand::None => "",
        }
    }

    /// Parses both canonical English values and legacy Chinese labels (`上起手` / `中起手` / `下起手`).
    pub fn from_legacy_str(raw: &str) -> Self {
        match raw.trim() {
            "top" | "上起手" => GripHand::Top,
            "middle" | "中起手" => GripHand::Middle,
            "bottom" | "下起手" => GripHand::Bottom,
            _ => GripHand::None,
        }
    }
}

impl fmt::Display for GripHand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GripHand {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "top" => Ok(GripHand::Top),
            "middle" => Ok(GripHand::Middle),
            "bottom" => Ok(GripHand::Bottom),
            "" => Ok(GripHand::None),
            other => Err(DomainParseError {
                kind: "GripHand",
                value: other.to_string(),
            }),
        }
    }
}

/// Ownership classification for modules and state sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum EntityType {
    #[serde(rename = "builtIn")]
    BuiltIn,
    #[default]
    #[serde(rename = "custom")]
    Custom,
}

impl EntityType {
    /// Canonical serialized identifier (`"builtIn"` or `"custom"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            EntityType::BuiltIn => "builtIn",
            EntityType::Custom => "custom",
        }
    }
}

impl fmt::Display for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntityType {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "builtIn" => Ok(EntityType::BuiltIn),
            "custom" => Ok(EntityType::Custom),
            other => Err(DomainParseError {
                kind: "EntityType",
                value: other.to_string(),
            }),
        }
    }
}

/// Image format stored on states and custom letter icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ImageType {
    #[serde(rename = "svg")]
    Svg,
    #[serde(rename = "png")]
    Png,
    #[serde(rename = "jpeg")]
    Jpeg,
    #[serde(rename = "webp")]
    Webp,
    #[default]
    #[serde(rename = "")]
    Empty,
}

impl ImageType {
    /// Canonical lowercase extension string (`"svg"`, `"png"`, `"jpeg"`, `"webp"`, or `""`).
    pub const fn as_str(self) -> &'static str {
        match self {
            ImageType::Svg => "svg",
            ImageType::Png => "png",
            ImageType::Jpeg => "jpeg",
            ImageType::Webp => "webp",
            ImageType::Empty => "",
        }
    }
}

impl fmt::Display for ImageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ImageType {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "svg" => Ok(ImageType::Svg),
            "png" => Ok(ImageType::Png),
            "jpeg" | "jpg" => Ok(ImageType::Jpeg),
            "webp" => Ok(ImageType::Webp),
            "" => Ok(ImageType::Empty),
            other => Err(DomainParseError {
                kind: "ImageType",
                value: other.to_string(),
            }),
        }
    }
}

/// Supported UI & documentation locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AppLocale {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en-US")]
    EnUs,
}

impl AppLocale {
    /// Canonical BCP-47 locale tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            AppLocale::ZhCn => "zh-CN",
            AppLocale::EnUs => "en-US",
        }
    }
}

impl fmt::Display for AppLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AppLocale {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "zh-CN" | "zh" => Ok(AppLocale::ZhCn),
            "en-US" | "en" => Ok(AppLocale::EnUs),
            other => Err(DomainParseError {
                kind: "AppLocale",
                value: other.to_string(),
            }),
        }
    }
}

/// Standard WCA sticker color identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WcaColorId {
    White,
    Yellow,
    Green,
    Blue,
    Orange,
    Red,
}

impl WcaColorId {
    /// All six WCA colors.
    pub const ALL: [WcaColorId; 6] = [
        WcaColorId::White,
        WcaColorId::Yellow,
        WcaColorId::Green,
        WcaColorId::Blue,
        WcaColorId::Orange,
        WcaColorId::Red,
    ];

    /// Lowercase color name.
    pub const fn as_str(self) -> &'static str {
        match self {
            WcaColorId::White => "white",
            WcaColorId::Yellow => "yellow",
            WcaColorId::Green => "green",
            WcaColorId::Blue => "blue",
            WcaColorId::Orange => "orange",
            WcaColorId::Red => "red",
        }
    }
}

impl fmt::Display for WcaColorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WcaColorId {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "white" => Ok(WcaColorId::White),
            "yellow" => Ok(WcaColorId::Yellow),
            "green" => Ok(WcaColorId::Green),
            "blue" => Ok(WcaColorId::Blue),
            "orange" => Ok(WcaColorId::Orange),
            "red" => Ok(WcaColorId::Red),
            other => Err(DomainParseError {
                kind: "WcaColorId",
                value: other.to_string(),
            }),
        }
    }
}

/// WCA timing penalty attached to a solve record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SolvePenalty {
    #[default]
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "+2")]
    Plus2,
    #[serde(rename = "DNF")]
    Dnf,
}

impl SolvePenalty {
    /// Canonical serialized string (`"ok"`, `"+2"`, `"DNF"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            SolvePenalty::Ok => "ok",
            SolvePenalty::Plus2 => "+2",
            SolvePenalty::Dnf => "DNF",
        }
    }
}

impl fmt::Display for SolvePenalty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SolvePenalty {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "ok" => Ok(SolvePenalty::Ok),
            "+2" => Ok(SolvePenalty::Plus2),
            "DNF" | "dnf" => Ok(SolvePenalty::Dnf),
            other => Err(DomainParseError {
                kind: "SolvePenalty",
                value: other.to_string(),
            }),
        }
    }
}

/// Timer start trigger mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimerStartMode {
    Instant,
    #[default]
    Hold,
}

impl TimerStartMode {
    /// Canonical string (`"instant"` or `"hold"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            TimerStartMode::Instant => "instant",
            TimerStartMode::Hold => "hold",
        }
    }
}

impl fmt::Display for TimerStartMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TimerStartMode {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "instant" => Ok(TimerStartMode::Instant),
            "hold" => Ok(TimerStartMode::Hold),
            other => Err(DomainParseError {
                kind: "TimerStartMode",
                value: other.to_string(),
            }),
        }
    }
}

/// Origin of a recorded timer solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SolveSource {
    #[default]
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "smart-cube")]
    SmartCube,
}

impl SolveSource {
    /// Canonical string (`"manual"` or `"smart-cube"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            SolveSource::Manual => "manual",
            SolveSource::SmartCube => "smart-cube",
        }
    }
}

impl fmt::Display for SolveSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SolveSource {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "manual" => Ok(SolveSource::Manual),
            "smart-cube" => Ok(SolveSource::SmartCube),
            other => Err(DomainParseError {
                kind: "SolveSource",
                value: other.to_string(),
            }),
        }
    }
}

/// Built-in preset module keys across 2x2, 3x3, and 4x4 packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PresetModuleKey {
    Lbl,
    F2l,
    Oll,
    Pll,
    Roux,
    Zbls,
    Zbll,
    Coll,
    Wv,
    Ortega,
    Cll,
    Redux4,
    Parity4,
}

impl PresetModuleKey {
    /// Uppercase canonical preset module identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            PresetModuleKey::Lbl => "LBL",
            PresetModuleKey::F2l => "F2L",
            PresetModuleKey::Oll => "OLL",
            PresetModuleKey::Pll => "PLL",
            PresetModuleKey::Roux => "ROUX",
            PresetModuleKey::Zbls => "ZBLS",
            PresetModuleKey::Zbll => "ZBLL",
            PresetModuleKey::Coll => "COLL",
            PresetModuleKey::Wv => "WV",
            PresetModuleKey::Ortega => "ORTEGA",
            PresetModuleKey::Cll => "CLL",
            PresetModuleKey::Redux4 => "REDUX4",
            PresetModuleKey::Parity4 => "PARITY4",
        }
    }
}

impl fmt::Display for PresetModuleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PresetModuleKey {
    type Err = DomainParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "LBL" => Ok(PresetModuleKey::Lbl),
            "F2L" => Ok(PresetModuleKey::F2l),
            "OLL" => Ok(PresetModuleKey::Oll),
            "PLL" => Ok(PresetModuleKey::Pll),
            "ROUX" => Ok(PresetModuleKey::Roux),
            "ZBLS" => Ok(PresetModuleKey::Zbls),
            "ZBLL" => Ok(PresetModuleKey::Zbll),
            "COLL" => Ok(PresetModuleKey::Coll),
            "WV" => Ok(PresetModuleKey::Wv),
            "ORTEGA" => Ok(PresetModuleKey::Ortega),
            "CLL" => Ok(PresetModuleKey::Cll),
            "REDUX4" => Ok(PresetModuleKey::Redux4),
            "PARITY4" => Ok(PresetModuleKey::Parity4),
            other => Err(DomainParseError {
                kind: "PresetModuleKey",
                value: other.to_string(),
            }),
        }
    }
}

/// Top-level algorithm module record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub name: String,
    pub desc: String,
    #[serde(rename = "type")]
    pub entity_type: EntityType,
    pub sort: i64,
    pub cube_mode: CubeMode,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    pub create_time: String,
}

/// Set (subgroup) belonging to a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub module_id: i64,
    pub name: String,
    pub desc: String,
    #[serde(rename = "type")]
    pub entity_type: EntityType,
    pub sort: i64,
    pub cube_mode: CubeMode,
    pub create_time: String,
}

/// Shared cube case / state entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub code: String,
    pub name: String,
    pub desc: String,
    pub image: String,
    pub image_type: ImageType,
    pub cube_mode: CubeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_key: Option<String>,
    pub create_time: String,
}

/// Many-to-many link placing a state into a set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSetRelRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub state_id: i64,
    pub set_id: i64,
    pub sort: i64,
    pub cube_mode: CubeMode,
}

/// Algorithm or scramble entry attached to a state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormulaRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub state_id: i64,
    pub content: String,
    pub formatted: String,
    pub hand: GripHand,
    pub remark: String,
    pub mastered: bool,
    pub is_scramble: bool,
    pub sort: i64,
    pub cube_mode: CubeMode,
    pub create_time: String,
}

/// Custom icon override for a single move notation token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LetterImageRecord {
    pub key: String,
    pub mode: CubeMode,
    pub letter: String,
    pub image: String,
    pub image_type: ImageType,
    pub update_time: String,
}

/// Snapshot record stored in local backups table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub name: String,
    pub note: String,
    pub data_json: String,
    pub created_at: String,
}

/// Persistent key-value application setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingRecord {
    pub key: String,
    pub value: String,
}

/// Recorded WCA timer or smart-cube solve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SolveRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub cube_mode: CubeMode,
    pub time_ms: u64,
    pub penalty: SolvePenalty,
    pub scramble: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SolveSource>,
    pub created_at: String,
}

/// Inner collection bundle inside `ExportPayloadV1`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDataV1 {
    #[serde(default)]
    pub modules: Vec<ModuleRecord>,
    #[serde(default)]
    pub sets: Vec<SetRecord>,
    #[serde(default)]
    pub states: Vec<StateRecord>,
    #[serde(default)]
    pub state_set_rel: Vec<StateSetRelRecord>,
    #[serde(default)]
    pub formulas: Vec<FormulaRecord>,
    #[serde(default)]
    pub letter_images: Vec<LetterImageRecord>,
}

/// Version 1 portable JSON export/backup envelope compatible with legacy CubeBase exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPayloadV1 {
    pub schema_version: u32,
    pub app: String,
    pub exported_at: String,
    pub data: ExportDataV1,
}

impl ExportPayloadV1 {
    /// Serializes this export envelope into a compact JSON string.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Parses an `ExportPayloadV1` envelope from a JSON string.
    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }
}

/// Seed formula inside a bundled preset state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetFormulaSeed {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<GripHand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_scramble: Option<bool>,
}

/// Seed case state inside a bundled preset module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetStateSeed {
    pub preset_key: String,
    pub code: String,
    pub name: String,
    pub desc: String,
    pub group: String,
    pub image_svg: String,
    pub formulas: Vec<PresetFormulaSeed>,
}

/// Seed module definition inside a bundled preset pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetModuleSeed {
    pub key: PresetModuleKey,
    pub name: String,
    pub desc: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub icon_svg: String,
    pub groups: Vec<String>,
    pub states: Vec<PresetStateSeed>,
}

/// Root schema for `assets/presets/{2x2,3x3,4x4}.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetPackDefinition {
    pub id: String,
    pub version: String,
    pub cube_mode: CubeMode,
    pub modules: Vec<PresetModuleSeed>,
}

/// World-record replay entry from `assets/presets/world_records.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldRecordPreset {
    pub id: String,
    pub title: String,
    pub holder: String,
    pub competition: String,
    pub date: String,
    pub time_ms: u64,
    pub tps: f64,
    pub scramble: String,
    pub inspection: String,
    pub solution: String,
    pub summary: String,
}
