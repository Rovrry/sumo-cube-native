//! Linux system integration services for SuMo (BlueZ smart cube, LAN phone gyro,
//! Secret Service + streaming AI gateway, offline ffmpeg video export, and PCM audio cues).

use std::path::{Path, PathBuf};

pub mod ai_gateway;
pub mod audio;
pub mod ble;
pub mod phone_gyro;
pub mod secrets;
pub mod video_exporter;

/// Workspace version identifier.
pub fn services_version() -> &'static str {
    sumo_core::core_version()
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}
