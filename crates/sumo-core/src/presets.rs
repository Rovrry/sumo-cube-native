//! Compile-time embedded 344-case preset packs and world-record replays.
//!
//! Each puzzle dimension (`2x2`, `3x3`, `4x4`) and the world-record list is lazily parsed
//! from embedded JSON on first access via [`OnceLock`], avoiding disk I/O at runtime
//! and keeping unused puzzle packs unallocated.

use std::sync::OnceLock;

use crate::domain::{CubeMode, PresetPackDefinition, WorldRecordPreset};

const PRESETS_2X2_JSON: &str = include_str!("../../../assets/presets/2x2.json");
const PRESETS_3X3_JSON: &str = include_str!("../../../assets/presets/3x3.json");
const PRESETS_4X4_JSON: &str = include_str!("../../../assets/presets/4x4.json");
const WORLD_RECORDS_JSON: &str = include_str!("../../../assets/presets/world_records.json");

static PACK_2X2: OnceLock<PresetPackDefinition> = OnceLock::new();
static PACK_3X3: OnceLock<PresetPackDefinition> = OnceLock::new();
static PACK_4X4: OnceLock<PresetPackDefinition> = OnceLock::new();
static WORLD_RECORDS: OnceLock<Vec<WorldRecordPreset>> = OnceLock::new();

fn parse_pack(raw: &str, mode: CubeMode) -> PresetPackDefinition {
    serde_json::from_str(raw).unwrap_or_else(|_| PresetPackDefinition {
        id: String::new(),
        version: String::new(),
        cube_mode: mode,
        modules: Vec::new(),
    })
}

/// Lazily parses and returns the bundled preset pack for `mode`.
pub fn load_preset_pack(mode: CubeMode) -> &'static PresetPackDefinition {
    match mode {
        CubeMode::Cube2x2 => {
            PACK_2X2.get_or_init(|| parse_pack(PRESETS_2X2_JSON, CubeMode::Cube2x2))
        }
        CubeMode::Cube3x3 => {
            PACK_3X3.get_or_init(|| parse_pack(PRESETS_3X3_JSON, CubeMode::Cube3x3))
        }
        CubeMode::Cube4x4 => {
            PACK_4X4.get_or_init(|| parse_pack(PRESETS_4X4_JSON, CubeMode::Cube4x4))
        }
    }
}

/// Lazily parses and returns the bundled WCA 3×3 world-record solve replays.
pub fn load_world_records() -> &'static [WorldRecordPreset] {
    WORLD_RECORDS
        .get_or_init(|| serde_json::from_str(WORLD_RECORDS_JSON).unwrap_or_default())
        .as_slice()
}
