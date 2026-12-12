//! Pure domain engine for SuMo (zero GUI or OS side effects).

pub mod analyzer;
pub mod cube;
pub mod domain;
pub mod i18n;
pub mod legend;
pub mod presets;
pub mod timer;

pub use analyzer::*;
pub use cube::*;
pub use domain::*;
pub use i18n::{localize_builtin_label, t, try_t};
pub use legend::*;
pub use presets::{load_preset_pack, load_world_records};
pub use timer::*;

/// Workspace package version identifier.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
