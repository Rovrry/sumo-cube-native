//! Freedesktop Secret Service (`oo7`) credential storage with explicit `0600` local fallback.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

const KEYRING_ATTRIBUTES: [(&str, &str); 2] = [
    ("app", "io.github.rovrry.sumo-cube"),
    ("kind", "ai_api_key"),
];
const KEYRING_ITEM_LABEL: &str = "SuMo Cube AI Gateway API Key";

/// Active storage backend used for the AI gateway API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretBackendKind {
    FreedesktopKeyring,
    LocalFileFallback,
    Unavailable,
}

/// Errors produced by [`SecretStore`].
#[derive(Debug, Error)]
pub enum SecretError {
    #[error("系统 Secret Service 不可用：{0}")]
    KeyringUnavailable(String),
    #[error("API Key 不能为空")]
    EmptyKey,
    #[error("读写本地降级密钥文件失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("本地降级密钥文件格式无效：{0}")]
    InvalidData(String),
    #[error("系统密钥环操作失败：{0}")]
    KeyringOperation(String),
}

/// Secret store backed by Freedesktop Secret Service (`oo7::Keyring`) with an
/// opt-in `0600` local fallback file for headless/minimal Linux sessions.
#[derive(Debug, Clone)]
pub struct SecretStore {
    fallback_path: PathBuf,
    keyring_enabled: bool,
}

impl SecretStore {
    /// Creates a store backed by the system Secret Service with `fallback_path`
    /// used only when explicitly authorized (`allow_local_fallback = true`).
    pub fn new(fallback_path: PathBuf) -> Self {
        Self {
            fallback_path,
            keyring_enabled: true,
        }
    }

    /// Creates a local-only store that bypasses the system Secret Service.
    /// Useful for deterministic offline workflows and isolated tests.
    pub fn new_local_only(fallback_path: PathBuf) -> Self {
        Self {
            fallback_path,
            keyring_enabled: false,
        }
    }

    /// Creates a store with configurable Secret Service usage.
    pub fn with_keyring_enabled(fallback_path: PathBuf, keyring_enabled: bool) -> Self {
        Self {
            fallback_path,
            keyring_enabled,
        }
    }

    /// Returns the configured local fallback file path.
    pub fn fallback_path(&self) -> &Path {
        &self.fallback_path
    }

    async fn try_open_keyring(&self) -> Result<oo7::Keyring, String> {
        if !self.keyring_enabled {
            return Err("Secret Service 已禁用".to_string());
        }
        let keyring = oo7::Keyring::new().await.map_err(|err| err.to_string())?;
        if keyring.is_locked().await.unwrap_or(false) {
            keyring.unlock().await.map_err(|err| err.to_string())?;
        }
        Ok(keyring)
    }

    /// Saves the API key into the Freedesktop Secret Service. When unavailable,
    /// refuses unless `allow_local_fallback` is `true`, in which case it writes
    /// atomically to `fallback_path` with `0o600` permissions on Unix.
    pub async fn save_api_key(
        &self,
        key: &str,
        allow_local_fallback: bool,
    ) -> Result<SecretBackendKind, SecretError> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(SecretError::EmptyKey);
        }

        match self.try_open_keyring().await {
            Ok(keyring) => {
                match keyring
                    .create_item(
                        KEYRING_ITEM_LABEL,
                        &KEYRING_ATTRIBUTES,
                        oo7::Secret::text(trimmed),
                        true,
                    )
                    .await
                {
                    Ok(()) => {
                        let _ = remove_file_if_exists(&self.fallback_path).await;
                        Ok(SecretBackendKind::FreedesktopKeyring)
                    }
                    Err(err) => {
                        if allow_local_fallback {
                            write_secret_file_0600(&self.fallback_path, trimmed).await?;
                            Ok(SecretBackendKind::LocalFileFallback)
                        } else {
                            Err(SecretError::KeyringUnavailable(err.to_string()))
                        }
                    }
                }
            }
            Err(reason) => {
                if allow_local_fallback {
                    write_secret_file_0600(&self.fallback_path, trimmed).await?;
                    Ok(SecretBackendKind::LocalFileFallback)
                } else {
                    Err(SecretError::KeyringUnavailable(reason))
                }
            }
        }
    }

    /// Loads the stored API key and reports which backend currently provides it.
    /// Never reads the local fallback file when `allow_local_fallback` is `false`.
    pub async fn load_api_key(
        &self,
        allow_local_fallback: bool,
    ) -> Result<(Option<String>, SecretBackendKind), SecretError> {
        if let Ok(keyring) = self.try_open_keyring().await {
            match keyring.search_items(&KEYRING_ATTRIBUTES).await {
                Ok(items) => {
                    for item in items {
                        if item.is_locked().await.unwrap_or(false) {
                            let _ = item.unlock().await;
                        }
                        if let Ok(secret) = item.secret().await {
                            if let Some(val) =
                                secret.as_str().map(str::trim).filter(|s| !s.is_empty())
                            {
                                return Ok((
                                    Some(val.to_string()),
                                    SecretBackendKind::FreedesktopKeyring,
                                ));
                            }
                        }
                    }
                    if allow_local_fallback {
                        if let Some(val) = read_secret_file(&self.fallback_path).await? {
                            return Ok((Some(val), SecretBackendKind::LocalFileFallback));
                        }
                    }
                    return Ok((None, SecretBackendKind::FreedesktopKeyring));
                }
                Err(_) if allow_local_fallback => {
                    if let Some(val) = read_secret_file(&self.fallback_path).await? {
                        return Ok((Some(val), SecretBackendKind::LocalFileFallback));
                    }
                    return Ok((None, SecretBackendKind::Unavailable));
                }
                Err(err) => return Err(SecretError::KeyringOperation(err.to_string())),
            }
        }

        if allow_local_fallback {
            if let Some(val) = read_secret_file(&self.fallback_path).await? {
                return Ok((Some(val), SecretBackendKind::LocalFileFallback));
            }
        }

        Ok((None, SecretBackendKind::Unavailable))
    }

    /// Deletes any stored API key from both the system keyring (if reachable)
    /// and the local fallback file.
    pub async fn delete_api_key(&self) -> Result<(), SecretError> {
        if let Ok(keyring) = self.try_open_keyring().await {
            keyring
                .delete(&KEYRING_ATTRIBUTES)
                .await
                .map_err(|err| SecretError::KeyringOperation(err.to_string()))?;
        }
        remove_file_if_exists(&self.fallback_path).await?;
        Ok(())
    }
}

/// Masks an API key for safe display in settings UI and logs.
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

async fn read_secret_file(path: &Path) -> Result<Option<String>, SecretError> {
    let path_owned = path.to_path_buf();
    tokio::task::spawn_blocking(move || match fs::read(&path_owned) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes)
                .map_err(|err| SecretError::InvalidData(err.to_string()))?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(SecretError::Io(err)),
    })
    .await
    .map_err(|err| SecretError::Io(std::io::Error::other(err.to_string())))?
}

async fn remove_file_if_exists(path: &Path) -> Result<(), SecretError> {
    let path_owned = path.to_path_buf();
    tokio::task::spawn_blocking(move || match fs::remove_file(&path_owned) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SecretError::Io(err)),
    })
    .await
    .map_err(|err| SecretError::Io(std::io::Error::other(err.to_string())))?
}

async fn write_secret_file_0600(path: &Path, secret: &str) -> Result<(), SecretError> {
    let path_owned = path.to_path_buf();
    let secret_owned = secret.to_string();

    tokio::task::spawn_blocking(move || {
        let parent = path_owned.parent().ok_or_else(|| {
            SecretError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "fallback_path 缺少父目录",
            ))
        })?;
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }

        let tmp_name = format!(".ai_api_key.{}.tmp", Uuid::new_v4());
        let tmp_path = parent.join(tmp_name);

        let write_result = (|| -> std::io::Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }

            let mut file = opts.open(&tmp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(secret_owned.as_bytes())?;
            file.sync_all()?;
            drop(file);

            fs::rename(&tmp_path, &path_owned)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path_owned, fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(SecretError::Io(err));
        }

        Ok(())
    })
    .await
    .map_err(|err| SecretError::Io(std::io::Error::other(err.to_string())))?
}
