use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use snapshelf_protocol::{clamp_shelf_limit, server_namespace_key, DEFAULT_SHELF_LIMIT};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub capture_shortcut: String,
    pub shelf_shortcut: String,
    pub shelf_limit: usize,
    pub dock_monitor_id: Option<u32>,
    pub autostart: bool,
    pub server_url: String,
    pub cert_fingerprint: String,
    pub device_id: String,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicAppSettings {
    pub capture_shortcut: String,
    pub shelf_shortcut: String,
    pub shelf_limit: usize,
    pub dock_monitor_id: Option<u32>,
    pub autostart: bool,
    pub server_url: String,
    pub cert_fingerprint: String,
    pub device_id: String,
    pub device_name: String,
}

/// 显式使用 clear_dock_monitor 解决 Option<Option<u32>> 反序列化无法区分缺失与 null 的问题
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SettingsPatch {
    pub capture_shortcut: Option<String>,
    pub shelf_shortcut: Option<String>,
    pub shelf_limit: Option<usize>,
    pub dock_monitor_id: Option<u32>,
    pub clear_dock_monitor: Option<bool>,
    pub autostart: Option<bool>,
    pub server_url: Option<String>,
    pub cert_fingerprint: Option<String>,
}

impl AppConfig {
    pub fn default_new() -> Self {
        let host_label = if cfg!(target_os = "macos") {
            "macOS"
        } else if cfg!(target_os = "windows") {
            "Windows"
        } else {
            "Desktop"
        };

        Self {
            capture_shortcut: "Alt+Shift+X".to_string(),
            shelf_shortcut: "Alt+Shift+S".to_string(),
            shelf_limit: DEFAULT_SHELF_LIMIT,
            dock_monitor_id: None,
            autostart: false,
            server_url: String::new(),
            cert_fingerprint: String::new(),
            device_id: uuid::Uuid::now_v7().to_string(),
            device_name: format!("FilmClasp-{host_label}"),
        }
    }

    /// 返回按服务器地址隔离的独立本地缓存目录（纯本地模式与不同服务器互不串库）
    pub fn cache_root_dir(&self, base_data_dir: &Path) -> PathBuf {
        if self.is_sync_configured() {
            let ns = server_namespace_key(&self.server_url);
            return base_data_dir.join("servers").join(ns);
        }
        base_data_dir.join("local")
    }

    pub fn is_sync_configured(&self) -> bool {
        !self.server_url.trim().is_empty()
    }

    pub fn to_public(&self) -> PublicAppSettings {
        PublicAppSettings {
            capture_shortcut: self.capture_shortcut.clone(),
            shelf_shortcut: self.shelf_shortcut.clone(),
            shelf_limit: self.shelf_limit,
            dock_monitor_id: self.dock_monitor_id,
            autostart: self.autostart,
            server_url: self.server_url.clone(),
            cert_fingerprint: self.cert_fingerprint.clone(),
            device_id: self.device_id.clone(),
            device_name: self.device_name.clone(),
        }
    }

    /// 应用配置补丁；返回服务器地址或指纹是否发生变更
    pub fn apply_patch(&mut self, patch: SettingsPatch) -> bool {
        let mut server_changed = false;

        if let Some(v) = patch.capture_shortcut {
            self.capture_shortcut = v;
        }
        if let Some(v) = patch.shelf_shortcut {
            self.shelf_shortcut = v;
        }
        if let Some(v) = patch.shelf_limit {
            self.shelf_limit = clamp_shelf_limit(v);
        }
        if patch.clear_dock_monitor == Some(true) {
            self.dock_monitor_id = None;
        } else if let Some(v) = patch.dock_monitor_id {
            self.dock_monitor_id = Some(v);
        }
        if let Some(v) = patch.autostart {
            self.autostart = v;
        }
        if let Some(v) = patch.server_url {
            let trimmed = v.trim().trim_end_matches('/').to_string();
            if trimmed != self.server_url {
                self.server_url = trimmed;
                server_changed = true;
            }
        }
        if let Some(v) = patch.cert_fingerprint {
            let trimmed = v.trim().to_string();
            if trimmed != self.cert_fingerprint {
                self.cert_fingerprint = trimmed;
                server_changed = true;
            }
        }
        server_changed
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.json")
}

pub fn load_config(data_dir: &Path) -> AppConfig {
    let path = config_path(data_dir);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
            cfg.shelf_limit = clamp_shelf_limit(cfg.shelf_limit);
            return cfg;
        }
    }
    let cfg = AppConfig::default_new();
    let _ = save_config(data_dir, &cfg);
    cfg
}

pub fn save_config(data_dir: &Path, cfg: &AppConfig) -> Result<(), std::io::Error> {
    fs::create_dir_all(data_dir)?;
    let path = config_path(data_dir);
    let tmp = data_dir.join(format!("config.{}.tmp", snapshelf_protocol::new_item_id()));
    let content = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(tmp, path)?;
    Ok(())
}
