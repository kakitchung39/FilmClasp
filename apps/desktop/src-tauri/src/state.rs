use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::cache::LocalShelfCache;
use crate::capture::PendingCapture;
use crate::config::AppConfig;
use crate::platform::HotkeyController;
use crate::sync::SyncCommand;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatusDto {
    pub connected: bool,
    pub configured: bool,
    pub server_url: String,
    pub last_error: Option<String>,
    pub pending_count: usize,
}

/// 缓存的目标停靠显示器与相架实际窗口几何（支撑原生全区域悬停感应，摆脱纯 DOM 悬停竞态）
#[derive(Debug, Clone, Copy)]
pub struct DockMonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale_factor: f32,
    pub has_right_neighbor: bool,
    pub shelf_x: i32,
    pub shelf_y: i32,
    pub shelf_width: i32,
    pub shelf_height: i32,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub config: RwLock<AppConfig>,
    pub cache: Mutex<LocalShelfCache>,
    /// 账号切换版本号：后台下载/编码任务写盘前比对代数，杜绝旧账号任务污染新账号缓存
    pub cache_epoch: AtomicU64,
    pub pending_capture: Mutex<Option<PendingCapture>>,
    pub hotkeys: Arc<HotkeyController>,
    pub sync_tx: UnboundedSender<SyncCommand>,
    pub sync_status: RwLock<SyncStatusDto>,
    /// 在途原图下载集合：保证同一 item_id 同一时刻至多一个下载任务
    pub in_flight_downloads: Mutex<HashSet<String>>,
    /// 目标停靠屏几何缓存
    pub dock_rect: RwLock<Option<DockMonitorRect>>,
    /// 相架展开、悬停、放大预览与原生拖出锁定状态
    pub shelf_visible: AtomicBool,
    pub shelf_hovered: AtomicBool,
    pub shelf_magnify_active: AtomicBool,
    pub shelf_drag_locked: AtomicBool,
    pub shelf_opened_at: Mutex<Option<Instant>>,
    /// 设置窗口创建并发防重锁（配合异步窗口创建防止 Windows 死锁和重复弹窗）
    pub settings_opening: AtomicBool,
    /// Overlay / Shelf 按需创建串行锁与闲置销毁代数（闲置自动回归 0 WebView 纯 Rust 极低占用）
    pub overlay_build_lock: tokio::sync::Mutex<()>,
    pub shelf_build_lock: tokio::sync::Mutex<()>,
    pub overlay_idle_gen: AtomicU64,
    pub shelf_idle_gen: AtomicU64,
}

impl AppState {
    pub fn snapshot_sync_status(&self) -> SyncStatusDto {
        let mut st = self.sync_status.read().unwrap().clone();
        if let Ok(cache) = self.cache.lock() {
            st.pending_count = cache.pending_count();
        }
        st
    }

    pub fn current_cache_epoch(&self) -> u64 {
        self.cache_epoch.load(Ordering::Acquire)
    }

    /// 切换本地/账号隔离缓存目录，递增 epoch 使旧账号在途后台任务自动失效
    pub fn switch_cache_namespace(&self) -> Result<(), String> {
        let (target_dir, limit) = {
            let cfg = self.config.read().unwrap();
            (cfg.cache_root_dir(&self.data_dir), cfg.shelf_limit)
        };
        let next_cache = LocalShelfCache::open(target_dir, limit)
            .map_err(|e| format!("failed to switch cache dir: {e}"))?;
        {
            let mut guard = self.cache.lock().unwrap();
            *guard = next_cache;
        }
        self.cache_epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut dl) = self.in_flight_downloads.lock() {
            dl.clear();
        }
        Ok(())
    }

    pub fn is_shelf_visible(&self) -> bool {
        self.shelf_visible.load(Ordering::Relaxed)
    }

    pub fn set_shelf_visible(&self, visible: bool) {
        self.shelf_visible.store(visible, Ordering::Relaxed);
    }

    pub fn is_shelf_hovered(&self) -> bool {
        self.shelf_hovered.load(Ordering::Relaxed)
    }

    pub fn is_shelf_magnify_active(&self) -> bool {
        self.shelf_magnify_active.load(Ordering::Relaxed)
    }

    pub fn is_shelf_drag_locked(&self) -> bool {
        self.shelf_drag_locked.load(Ordering::Relaxed)
    }

    pub fn mark_shelf_opened_now(&self) {
        if let Ok(mut g) = self.shelf_opened_at.lock() {
            *g = Some(Instant::now());
        }
    }

    pub fn shelf_open_elapsed_ms(&self) -> u128 {
        self.shelf_opened_at
            .lock()
            .ok()
            .and_then(|g| g.map(|t| t.elapsed().as_millis()))
            .unwrap_or(u128::MAX)
    }
}
