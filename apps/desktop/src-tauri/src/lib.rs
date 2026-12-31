pub mod cache;
pub mod capture;
pub mod clipboard;
pub mod commands;
pub mod config;
pub mod platform;
pub mod state;
pub mod sync;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri_plugin_autostart::ManagerExt as AutostartExt;
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::mpsc::unbounded_channel;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use xcap::Monitor;

use crate::cache::LocalShelfCache;
use crate::commands::{
    cancel_capture, check_permissions, collapse_shelf_now, commit_capture, connect_sync_server,
    copy_shelf_item, delete_shelf_item, disconnect_sync_server, force_sync_now,
    get_capture_pixels, get_pending_capture_meta, get_settings, get_sync_status, list_monitors,
    list_shelf_items, notify_shelf_ready, open_permission_settings, open_settings_window,
    overlay_frame_ready, prepare_drag_icon, probe_sync_server, relaunch_app,
    restart_hotkey_listener, run_capture_flow, set_hotkey_capture_paused, set_overlay_ime_focus,
    set_shelf_drag_lock, set_shelf_hovered, set_shelf_magnify_active, trigger_capture,
    update_settings, EVENT_SHELF_VISIBILITY_CHANGED,
};
use crate::config::load_config;
use crate::platform::{HotkeyAction, HotkeyController};
use crate::state::{AppState, DockMonitorRect, SyncStatusDto};
use crate::sync::spawn_sync_worker;

const SHELF_LOGICAL_WIDTH: f32 = 460.0;
const SHELF_DRAWER_ACTIVE_WIDTH: i32 = 188;
const EDGE_HOTZONE_UNITS: i32 = 10;
const EDGE_PROXIMITY_UNITS: i32 = 160;
const EDGE_DEBOUNCE_MS: u64 = 70;
const SHELF_OPEN_GRACE_MS: u128 = 650;
const LEAVE_COLLAPSE_DELAY_MS: u64 = 340;
const EDGE_POLL_ACTIVE_MS: u64 = 35;
#[cfg(target_os = "macos")]
const EDGE_POLL_MAC_OPEN_MS: u64 = 16;
const EDGE_POLL_IDLE_MS: u64 = 220;
const MONITOR_REFRESH_INTERVAL_SECS: u64 = 30;
const SHELF_HIDE_ANIM_MS: u64 = 380;

#[cfg(target_os = "macos")]
#[derive(Clone, serde::Serialize)]
struct ShelfPointerPayload {
    x: i32,
    y: i32,
    inside: bool,
}

static TRAY_SYNC_ITEM: OnceLock<Mutex<Option<MenuItem<tauri::Wry>>>> = OnceLock::new();

/// 运行期实时刷新托盘菜单「跨设备同步」状态文案（连接/断开服务器后立即生效，无需重启）
pub fn refresh_tray_sync_label(configured: bool) {
    let text = if configured {
        "跨设备同步：已配置服务器 ✓"
    } else {
        "跨设备同步：录入自建服务器…"
    };
    if let Some(lock) = TRAY_SYNC_ITEM.get() {
        if let Ok(guard) = lock.lock() {
            if let Some(item) = guard.as_ref() {
                let _ = item.set_text(text);
            }
        }
    }
}

pub fn run() {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("snapshelf_desktop_lib=info,FilmClasp=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .try_init();

    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // C06：单实例回调必须经异步任务打开设置窗口，绝不在 Windows 同步回调里直接 build WebView
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = open_settings_window(app_clone, None).await;
            });
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_drag::init());

    #[cfg(target_os = "macos")]
    {
        builder = builder.plugin(tauri_nspanel::init());
    }

    builder
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| dirs::data_local_dir().unwrap_or_default().join("FilmClasp"));

            let cfg = load_config(&data_dir);
            let cache_root = cfg.cache_root_dir(&data_dir);
            let cache = LocalShelfCache::open(cache_root, cfg.shelf_limit)?;
            let hotkeys = Arc::new(HotkeyController::new(
                &cfg.capture_shortcut,
                &cfg.shelf_shortcut,
            ));

            let (sync_tx, sync_rx) = unbounded_channel();
            let initial_sync_status = SyncStatusDto {
                connected: false,
                configured: cfg.is_sync_configured(),
                server_url: cfg.server_url.clone(),
                last_error: None,
                pending_count: cache.pending_count(),
            };

            app.manage(AppState {
                data_dir,
                config: RwLock::new(cfg),
                cache: Mutex::new(cache),
                cache_epoch: AtomicU64::new(1),
                pending_capture: Mutex::new(None),
                hotkeys: hotkeys.clone(),
                sync_tx,
                sync_status: RwLock::new(initial_sync_status),
                in_flight_downloads: Mutex::new(HashSet::new()),
                dock_rect: RwLock::new(None),
                shelf_visible: AtomicBool::new(false),
                shelf_hovered: AtomicBool::new(false),
                shelf_magnify_active: AtomicBool::new(false),
                shelf_drag_locked: AtomicBool::new(false),
                shelf_opened_at: Mutex::new(None),
                settings_opening: AtomicBool::new(false),
                overlay_build_lock: tokio::sync::Mutex::new(()),
                shelf_build_lock: tokio::sync::Mutex::new(()),
                overlay_creating: AtomicBool::new(false),
                shelf_creating: AtomicBool::new(false),
                last_ui_activity: Mutex::new(Instant::now()),
                shelf_prewarmed_at: Mutex::new(None),
                shelf_hide_gen: AtomicU64::new(0),
            });

            setup_tray(app.handle())?;

            platform::init_platform_windows(app.handle());
            reposition_shelf_window(app.handle());

            // 极致低占模式：双端冷启动 0 WebView 常驻，按需并行创建 + 边缘 120 单位预判预热 + 空闲自动彻底销毁

            // 启动独立轻线程全局热键监听（含远控切回自愈）
            spawn_hotkey_pipeline(app.handle().clone(), hotkeys);

            // 启动低频右侧边缘触碰检测 & 120 单位预判预热 & 目标屏全屏免打扰状态机
            spawn_edge_trigger_loop(app.handle().clone());

            // 双端统一空闲休眠回收器（连续办公不断档，停手后自动彻底卸载 WebView 并修剪 Windows 冷工作集）
            spawn_idle_reaper(app.handle().clone());

            // 启动后台两阶段同步引擎
            spawn_sync_worker(app.handle().clone(), sync_rx);

            info!("FilmClasp desktop initialized (0-WebView idle mode with edge prewarm)");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            trigger_capture,
            get_pending_capture_meta,
            overlay_frame_ready,
            get_capture_pixels,
            commit_capture,
            cancel_capture,
            set_overlay_ime_focus,
            notify_shelf_ready,
            list_shelf_items,
            copy_shelf_item,
            delete_shelf_item,
            prepare_drag_icon,
            set_shelf_drag_lock,
            set_shelf_hovered,
            set_shelf_magnify_active,
            collapse_shelf_now,
            open_settings_window,
            get_settings,
            update_settings,
            list_monitors,
            check_permissions,
            open_permission_settings,
            set_hotkey_capture_paused,
            restart_hotkey_listener,
            relaunch_app,
            probe_sync_server,
            force_sync_now,
            connect_sync_server,
            disconnect_sync_server,
            get_sync_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building FilmClasp")
        .run(|_app, event| {
            // 当最后一个按需 WebView 销毁后阻止应用退出；显式 app.exit(0)（code.is_some()）正常退出
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

fn spawn_hotkey_pipeline(app: AppHandle, hotkeys: Arc<HotkeyController>) {
    let (hk_tx, mut hk_rx) = unbounded_channel::<HotkeyAction>();
    platform::start_hotkey_listener(&app, hotkeys, hk_tx);

    tauri::async_runtime::spawn(async move {
        while let Some(action) = hk_rx.recv().await {
            match action {
                HotkeyAction::Capture => {
                    let app_cap = app.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(err) = run_capture_flow(&app_cap).await {
                            warn!("Hotkey capture flow failed: {err}");
                        }
                    });
                }
                HotkeyAction::ToggleShelf => {
                    let st = app.state::<AppState>();
                    let next = !st.is_shelf_visible();
                    set_shelf_open(&app, next);
                }
            }
        }
    });
}

pub fn restart_hotkeys(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.hotkeys.request_stop();
    platform::notify_platform_hotkeys_stop();
    let app_clone = app.clone();
    let hotkeys = state.hotkeys.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        spawn_hotkey_pipeline(app_clone, hotkeys);
    });
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let (autostart_enabled, sync_label) = {
        let st = app.state::<AppState>();
        let cfg = st.config.read().unwrap();
        let label = if cfg.is_sync_configured() {
            "跨设备同步：已配置服务器 ✓".to_string()
        } else {
            "跨设备同步：录入自建服务器…".to_string()
        };
        (cfg.autostart, label)
    };
    let perms = platform::check_permissions();
    let capture_item = MenuItemBuilder::with_id("capture", "立即截图").build(app)?;
    let shelf_item = MenuItemBuilder::with_id("toggle_shelf", "展开 / 收起菲林相架").build(app)?;
    let sync_item = MenuItemBuilder::with_id("sync_settings", sync_label).build(app)?;
    if let Ok(mut g) = TRAY_SYNC_ITEM.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(sync_item.clone());
    }
    let sep1 = PredefinedMenuItem::separator(app)?;
    let perm_label = if perms.screen_recording && perms.accessibility_or_input {
        "权限状态：录屏与辅助均已开启 ✓"
    } else if !perms.screen_recording {
        "⚠ 屏幕录制未生效（点此查看与重启）"
    } else {
        "热键状态：系统热键就绪（辅助功能未开）"
    };
    let perm_item = MenuItemBuilder::with_id("permissions", perm_label).build(app)?;
    let autostart_item = CheckMenuItemBuilder::with_id("autostart", "开机自动启动")
        .checked(autostart_enabled)
        .build(app)?;
    let settings_item = MenuItemBuilder::with_id("settings", "偏好设置…").build(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", "退出 FilmClasp 影夹").build(app)?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &capture_item,
            &shelf_item,
            &sync_item,
            &sep1,
            &perm_item,
            &autostart_item,
            &settings_item,
            &sep2,
            &quit_item,
        ])
        .build()?;

    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("FilmClasp 影夹")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "capture" => {
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(err) = run_capture_flow(&app_clone).await {
                        warn!("Tray capture flow failed: {err}");
                    }
                });
            }
            "toggle_shelf" => {
                let st = app.state::<AppState>();
                set_shelf_open(app, !st.is_shelf_visible());
            }
            "sync_settings" => {
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_settings_window(app_clone, Some("sync".to_string())).await;
                });
            }
            "permissions" | "settings" => {
                // C06：异步创建设置窗，避免 Windows 托盘回调死锁
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_settings_window(app_clone, Some("general".to_string())).await;
                });
            }
            "autostart" => {
                let st = app.state::<AppState>();
                let next = {
                    let mut cfg = st.config.write().unwrap();
                    cfg.autostart = !cfg.autostart;
                    let _ = crate::config::save_config(&st.data_dir, &cfg);
                    cfg.autostart
                };
                let manager = app.autolaunch();
                let _ = if next {
                    manager.enable()
                } else {
                    manager.disable()
                };
            }
            "quit" => {
                app.state::<AppState>().hotkeys.request_stop();
                platform::notify_platform_hotkeys_stop();
                app.exit(0);
            }
            _ => {}
        });

    #[cfg(target_os = "macos")]
    {
        if let Ok(decoded) = image::load_from_memory(include_bytes!("../icons/tray-template.png")) {
            let rgba = decoded.to_rgba8();
            let (w, h) = rgba.dimensions();
            let template_icon = tauri::image::Image::new_owned(rgba.into_raw(), w, h);
            tray = tray.icon_templated(template_icon);
        } else if let Some(icon) = app.default_window_icon() {
            tray = tray.icon(icon.clone());
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Some(icon) = app.default_window_icon() {
            tray = tray.icon(icon.clone());
        }
    }

    tray.build(app)?;
    Ok(())
}

fn resolve_dock_monitor(dock_id: Option<u32>) -> Option<DockMonitorRect> {
    let monitors = Monitor::all().ok()?;
    let target = dock_id
        .and_then(|id| monitors.iter().find(|m| m.id().ok() == Some(id)))
        .or_else(|| monitors.iter().find(|m| m.is_primary().unwrap_or(false)))
        .or_else(|| monitors.first())?;

    let x = target.x().unwrap_or(0);
    let y = target.y().unwrap_or(0);
    let width = target.width().unwrap_or(1920) as i32;
    let height = target.height().unwrap_or(1080) as i32;
    let scale_factor = target.scale_factor().unwrap_or(1.0).max(1.0);
    let right_edge = x + width;

    // 检测当前停靠屏右侧是否紧邻其他显示器（单屏或最右屏允许触发区包含最右 1 像素）
    let has_right_neighbor = monitors.iter().any(|m| {
        if m.id().ok() == target.id().ok() {
            return false;
        }
        let mx = m.x().unwrap_or(0);
        let my = m.y().unwrap_or(0);
        let mh = m.height().unwrap_or(0) as i32;
        mx >= right_edge - 2 && mx <= right_edge + 4 && my < y + height && my + mh > y
    });

    #[cfg(target_os = "macos")]
    let (shelf_w, shelf_h) = (
        SHELF_LOGICAL_WIDTH.round() as i32,
        ((height as f64) * 0.86).round().max(460.0) as i32,
    );
    #[cfg(not(target_os = "macos"))]
    let (shelf_w, shelf_h) = (
        (SHELF_LOGICAL_WIDTH * scale_factor).round() as i32,
        ((height as f32) * 0.86).round().max(460.0) as i32,
    );

    let shelf_x = x + width - shelf_w;
    let shelf_y = y + (height - shelf_h) / 2;

    Some(DockMonitorRect {
        x,
        y,
        width,
        height,
        scale_factor,
        has_right_neighbor,
        shelf_x,
        shelf_y,
        shelf_width: shelf_w,
        shelf_height: shelf_h,
    })
}

/// 将固定尺寸的 Shelf 窗口贴齐到停靠屏最右边缘（修复 H02/H03/H04 主线程、逻辑点与混合 DPI 顺序）
pub fn reposition_shelf_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    let dock_id = state.config.read().unwrap().dock_monitor_id;
    let Some(rect) = resolve_dock_monitor(dock_id) else {
        return;
    };
    if let Ok(mut guard) = state.dock_rect.write() {
        *guard = Some(rect);
    }

    let Some(shelf) = app.get_webview_window("shelf") else {
        return;
    };

    let win_for_main = shelf.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = win_for_main
                .set_position(LogicalPosition::new(rect.shelf_x as f64, rect.shelf_y as f64));
            let _ = win_for_main.set_size(LogicalSize::new(
                rect.shelf_width as f64,
                rect.shelf_height as f64,
            ));
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = win_for_main.set_position(PhysicalPosition::new(rect.shelf_x, rect.shelf_y));
            let _ = win_for_main
                .set_size(PhysicalSize::new(rect.shelf_width as u32, rect.shelf_height as u32));
        }
    });
}

/// 按需异步确保 Overlay 窗口就绪（绝不在 Windows 主线程/同步命令中 build，杜绝死锁）
pub async fn ensure_overlay_window(
    app: &AppHandle,
    init_w: u32,
    init_h: u32,
) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("overlay") {
        return Ok(existing);
    }

    let state = app.state::<AppState>();
    let _guard = state.overlay_build_lock.lock().await;
    if let Some(existing) = app.get_webview_window("overlay") {
        return Ok(existing);
    }

    state.overlay_creating.store(true, Ordering::Release);
    let app_build = app.clone();
    let w = (init_w.max(16)) as f64;
    let h = (init_h.max(16)) as f64;
    let build_res = tokio::task::spawn_blocking(move || {
        #[allow(unused_mut)]
        let mut builder =
            WebviewWindowBuilder::new(&app_build, "overlay", WebviewUrl::App("overlay.html".into()))
                .title("FilmClasp Overlay")
                .inner_size(w, h)
                .visible(false)
                .transparent(true)
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .shadow(false)
                .resizable(false);
        #[cfg(target_os = "windows")]
        {
            builder = builder.additional_browser_args(platform::WIN_WEBVIEW_LOW_MEM_ARGS);
        }
        builder
            .build()
            .map_err(|e| format!("failed to create overlay window: {e}"))
    })
    .await
    .map_err(|e| format!("overlay build task join error: {e}"));
    state.overlay_creating.store(false, Ordering::Release);

    let win = build_res??;

    // 同步等待主线程完成 macOS NSPanel 转换或 Windows WS_EX_TOOLWINDOW 设置
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let app_cfg = app.clone();
    let win_cfg = win.clone();
    let _ = app.run_on_main_thread(move || {
        platform::configure_overlay_window_on_main(&app_cfg, &win_cfg);
        let _ = tx.send(());
    });
    let _ = rx.await;

    Ok(win)
}

/// 按需异步确保 Shelf 窗口就绪并精准贴边（保留 100% 透明与非激活风格；冷态就绪后由前端 notify_shelf_ready 决定是否立即滑出）
pub async fn ensure_shelf_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("shelf") {
        return Ok(existing);
    }

    let state = app.state::<AppState>();
    let _guard = state.shelf_build_lock.lock().await;
    if let Some(existing) = app.get_webview_window("shelf") {
        return Ok(existing);
    }

    state.shelf_creating.store(true, Ordering::Release);
    let dock_opt = {
        let cached = *state.dock_rect.read().unwrap();
        cached.or_else(|| {
            let dock_id = state.config.read().unwrap().dock_monitor_id;
            let resolved = resolve_dock_monitor(dock_id);
            if let Some(r) = resolved {
                if let Ok(mut g) = state.dock_rect.write() {
                    *g = Some(r);
                }
            }
            resolved
        })
    };

    let app_build = app.clone();
    let build_res = tokio::task::spawn_blocking(move || {
        #[allow(unused_mut)]
        let mut builder =
            WebviewWindowBuilder::new(&app_build, "shelf", WebviewUrl::App("shelf.html".into()))
                .title("FilmClasp")
                .inner_size(SHELF_LOGICAL_WIDTH as f64, 680.0)
                .visible(false)
                .transparent(true)
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .shadow(false)
                .resizable(false);
        #[cfg(target_os = "windows")]
        {
            builder = builder.additional_browser_args(platform::WIN_WEBVIEW_LOW_MEM_ARGS);
        }
        builder
            .build()
            .map_err(|e| format!("failed to create shelf window: {e}"))
    })
    .await
    .map_err(|e| format!("shelf build task join error: {e}"));
    let win = match build_res {
        Ok(Ok(w)) => w,
        Ok(Err(e)) => {
            state.shelf_creating.store(false, Ordering::Release);
            return Err(e);
        }
        Err(e) => {
            state.shelf_creating.store(false, Ordering::Release);
            return Err(e);
        }
    };

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let app_cfg = app.clone();
    let win_cfg = win.clone();
    let _ = app.run_on_main_thread(move || {
        platform::configure_shelf_window_on_main(&app_cfg, &win_cfg);
        if let Some(rect) = dock_opt {
            #[cfg(target_os = "macos")]
            {
                let _ = win_cfg
                    .set_position(LogicalPosition::new(rect.shelf_x as f64, rect.shelf_y as f64));
                let _ = win_cfg.set_size(LogicalSize::new(
                    rect.shelf_width as f64,
                    rect.shelf_height as f64,
                ));
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = win_cfg.set_position(PhysicalPosition::new(rect.shelf_x, rect.shelf_y));
                let _ = win_cfg
                    .set_size(PhysicalSize::new(rect.shelf_width as u32, rect.shelf_height as u32));
            }
        }
        // 关键：若在建窗期间用户已触发 set_shelf_open(true)，直接按打开态配置并亮窗，
        // 严禁把已请求打开的窗口反手覆写成 set_ignore_cursor_events(true) 导致“睡死”或永久穿透！
        let st = app_cfg.state::<AppState>();
        if st.is_shelf_visible() {
            st.mark_shelf_opened_now();
            let _ = win_cfg.set_ignore_cursor_events(false);
            platform::show_shelf_non_activating_on_current_main_thread(&app_cfg, &win_cfg);
            let _ = win_cfg.emit(EVENT_SHELF_VISIBILITY_CHANGED, true);
        } else {
            let _ = win_cfg.set_ignore_cursor_events(true);
        }
        let _ = tx.send(());
    });
    let _ = rx.await;
    state.shelf_creating.store(false, Ordering::Release);

    Ok(win)
}

fn ensure_shelf_window_async(app: AppHandle) {
    if app.get_webview_window("shelf").is_some()
        || app.state::<AppState>().shelf_creating.load(Ordering::Acquire)
    {
        return;
    }
    tauri::async_runtime::spawn(async move {
        if let Err(err) = ensure_shelf_window(&app).await {
            warn!("Failed to lazily build shelf window: {err}");
            app.state::<AppState>().set_shelf_visible(false);
        }
    });
}

/// 双端极简后台休眠回收器（办公连续操作不断档 + 空闲彻底回归纯 Rust 极低占用）：
/// - 边缘 120 单位预热路过但 15 秒内未真展开的 Shelf 立刻静默回收，绝不因误擦边缘白占内存；
/// - 正常使用后：Overlay 保留 60 秒热态（隐藏瞬间已缩 1×1 释放全屏显存），Shelf 保留 120 秒热态供连续划出/拖图；
/// - 停手满 120 秒后彻底销毁全部闲置 WebView（macOS 安全归还 NSPanel，Windows 同步修剪内核冷工作集压至 ~0.4–1 MiB）。
fn spawn_idle_reaper(app: AppHandle) {
    const PREWARM_UNUSED_DESTROY_SECS: u64 = 15;
    const OVERLAY_IDLE_DESTROY_SECS: u64 = 60;
    const SHELF_IDLE_DESTROY_SECS: u64 = 120;

    tauri::async_runtime::spawn(async move {
        // 冷启动初始化完成 4 秒后先执行一次冷页修剪（仅 Windows 生效）
        tokio::time::sleep(Duration::from_secs(4)).await;
        if app.get_webview_window("overlay").is_none()
            && app.get_webview_window("shelf").is_none()
            && app.get_webview_window("settings").is_none()
        {
            platform::trim_process_working_set();
        }

        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let mut trimmed_for_current_idle = false;
        loop {
            tick.tick().await;
            let state = app.state::<AppState>();
            let idle_secs = state.ui_idle_secs();
            let has_capture = state
                .pending_capture
                .lock()
                .map(|g| g.is_some())
                .unwrap_or(false);

            if has_capture || idle_secs < OVERLAY_IDLE_DESTROY_SECS {
                trimmed_for_current_idle = false;
            }

            if !has_capture
                && !state.overlay_creating.load(Ordering::Acquire)
                && idle_secs >= OVERLAY_IDLE_DESTROY_SECS
                && app.get_webview_window("overlay").is_some()
            {
                platform::destroy_window(&app, "overlay");
                info!("Idle overlay WebView reclaimed after {idle_secs}s");
            }

            let shelf_busy = state.is_shelf_visible()
                || state.is_shelf_hovered()
                || state.is_shelf_magnify_active()
                || state.is_shelf_drag_locked()
                || state.shelf_creating.load(Ordering::Acquire);
            let settings_open = app.get_webview_window("settings").is_some();

            // 路过边缘触发的预热若 15 秒未真正展开，立刻回收回冷待机
            let unused_prewarm_expired = state
                .shelf_prewarm_elapsed_secs()
                .is_some_and(|s| s >= PREWARM_UNUSED_DESTROY_SECS);
            let should_reclaim_shelf = !has_capture
                && !shelf_busy
                && !settings_open
                && (idle_secs >= SHELF_IDLE_DESTROY_SECS || unused_prewarm_expired);

            if should_reclaim_shelf {
                let mut reclaimed_any = false;
                if app.get_webview_window("shelf").is_some() {
                    platform::destroy_window(&app, "shelf");
                    if let Ok(mut p) = state.shelf_prewarmed_at.lock() {
                        *p = None;
                    }
                    reclaimed_any = true;
                    info!("Idle shelf WebView reclaimed (entering ultra-low RAM cold standby)");
                }
                if reclaimed_any {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    platform::trim_process_working_set();
                    trimmed_for_current_idle = true;
                } else if !trimmed_for_current_idle
                    && app.get_webview_window("overlay").is_none()
                    && app.get_webview_window("shelf").is_none()
                {
                    platform::trim_process_working_set();
                    trimmed_for_current_idle = true;
                }
            }
        }
    });
}

pub fn set_shelf_open(app: &AppHandle, open: bool) {
    let state = app.state::<AppState>();
    state.touch_ui_activity();
    if state.is_shelf_visible() == open {
        return;
    }
    state.set_shelf_visible(open);
    let hide_gen = state.shelf_hide_gen.fetch_add(1, Ordering::AcqRel) + 1;

    if open {
        state.mark_shelf_opened_now();
        if let Some(shelf) = app.get_webview_window("shelf") {
            let app_main = app.clone();
            let win_main = shelf.clone();
            let _ = app.run_on_main_thread(move || {
                let _ = win_main.set_ignore_cursor_events(false);
                platform::show_shelf_non_activating_on_current_main_thread(&app_main, &win_main);
                let _ = win_main.emit(EVENT_SHELF_VISIBILITY_CHANGED, true);
            });
        } else {
            // 冷态按需重建相架窗口，首帧数据与监听器就绪后由前端 notify_shelf_ready 亮窗并触发完整 60fps 滑出动效
            ensure_shelf_window_async(app.clone());
        }
    } else {
        state.shelf_hovered.store(false, Ordering::Relaxed);
        state.shelf_magnify_active.store(false, Ordering::Relaxed);

        if let Some(shelf) = app.get_webview_window("shelf") {
            let win_main = shelf.clone();
            let _ = app.run_on_main_thread(move || {
                let _ = win_main.set_ignore_cursor_events(true);
                let _ = win_main.emit(EVENT_SHELF_VISIBILITY_CHANGED, false);
            });

            // 收起动效（320ms）完整播完后隐藏透明大窗，立刻释放 DWM / WindowServer 合成缓冲
            let app_hide = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(SHELF_HIDE_ANIM_MS)).await;
                let st = app_hide.state::<AppState>();
                if st.shelf_hide_gen.load(Ordering::Acquire) != hide_gen || st.is_shelf_visible() {
                    return;
                }
                if let Some(w) = app_hide.get_webview_window("shelf") {
                    platform::hide_shelf_window(&app_hide, &w);
                }
            });
        }
    }
}

/// 本机入架或远端同步来新图时，非激活自动探头展示 2.0 秒再静默收回（期间鼠标移入则自动转为常展态）
pub fn peek_shelf_temporarily(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _ = app.emit("snapshelf://shelf-peek", ());
    if state.is_shelf_visible() {
        state.mark_shelf_opened_now();
        return;
    }
    set_shelf_open(app, true);
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(2000)).await;
        loop {
            let st = app_clone.state::<AppState>();
            if !st.is_shelf_visible()
                || st.is_shelf_hovered()
                || st.is_shelf_magnify_active()
                || st.is_shelf_drag_locked()
            {
                break;
            }
            let elapsed = st.shelf_open_elapsed_ms();
            if elapsed >= 1900 {
                set_shelf_open(&app_clone, false);
                break;
            }
            let remain = (1950u128.saturating_sub(elapsed)).clamp(50, 2000) as u64;
            tokio::time::sleep(Duration::from_millis(remain)).await;
        }
    });
}

fn spawn_edge_trigger_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut edge_enter_at: Option<Instant> = None;
        let mut leave_at: Option<Instant> = None;
        let mut last_monitor_refresh = Instant::now();
        let mut prev_cx: Option<i32> = None;
        #[cfg(target_os = "macos")]
        let mut last_sent_pointer: Option<(i32, i32, bool)> = None;

        loop {
            let mut next_sleep_ms = EDGE_POLL_IDLE_MS;

            // 每 30 秒刷新一次停靠屏拓扑（降低空闲时系统显示枚举唤醒，热插拔显示器仍可自动贴边）
            if last_monitor_refresh.elapsed() >= Duration::from_secs(MONITOR_REFRESH_INTERVAL_SECS)
            {
                last_monitor_refresh = Instant::now();
                let dock_id = app.state::<AppState>().config.read().unwrap().dock_monitor_id;
                if let Some(latest) = resolve_dock_monitor(dock_id) {
                    let prev = *app.state::<AppState>().dock_rect.read().unwrap();
                    let changed = prev.map_or(true, |p| {
                        p.x != latest.x
                            || p.y != latest.y
                            || p.width != latest.width
                            || p.height != latest.height
                            || p.has_right_neighbor != latest.has_right_neighbor
                    });
                    if changed {
                        reposition_shelf_window(&app);
                    }
                }
            }

            let state = app.state::<AppState>();
            let visible = state.is_shelf_visible();
            let drag_locked = state.is_shelf_drag_locked();
            let magnify_active = state.is_shelf_magnify_active();

            if drag_locked {
                leave_at = None;
                tokio::time::sleep(Duration::from_millis(EDGE_POLL_ACTIVE_MS)).await;
                continue;
            }

            let dock_opt = *state.dock_rect.read().unwrap();
            let cursor_opt = platform::cursor_position();

            if let (Some(rect), Some((cx, cy))) = (dock_opt, cursor_opt) {
                let right_edge = rect.x + rect.width;
                let right_bound = if rect.has_right_neighbor {
                    right_edge - 1
                } else {
                    right_edge + 2
                };

                #[cfg(target_os = "macos")]
                let (hotzone_w, proximity_w, drawer_w, prewarm_w) = (
                    EDGE_HOTZONE_UNITS,
                    EDGE_PROXIMITY_UNITS,
                    SHELF_DRAWER_ACTIVE_WIDTH,
                    120,
                );
                #[cfg(not(target_os = "macos"))]
                let (hotzone_w, proximity_w, drawer_w, prewarm_w) = (
                    ((EDGE_HOTZONE_UNITS as f32) * rect.scale_factor).round() as i32,
                    ((EDGE_PROXIMITY_UNITS as f32) * rect.scale_factor).round() as i32,
                    ((SHELF_DRAWER_ACTIVE_WIDTH as f32) * rect.scale_factor).round() as i32,
                    (120.0 * rect.scale_factor).round() as i32,
                );

                let shelf_top = rect.shelf_y;
                let shelf_bottom = rect.shelf_y + rect.shelf_height;
                let near_edge = cx >= right_edge - proximity_w && cx <= right_bound;
                let in_hotzone = cx >= right_edge - hotzone_w
                    && cx <= right_bound
                    && cy >= shelf_top
                    && cy <= shelf_bottom;

                // 双端边缘预判预热：冷态下鼠标进入右侧 120 单位预备带且正在向边缘滑行时，
                // 提前在后台静默预热隐藏的 Shelf WebView，等鼠标真正撞边时实现 0ms 60fps 滑出！
                let moving_right = prev_cx.is_some_and(|px| cx > px + 2);
                let in_prewarm_zone = cx >= right_edge - prewarm_w
                    && cx <= right_bound
                    && cy >= shelf_top - 40
                    && cy <= shelf_bottom + 40;
                if !visible
                    && moving_right
                    && in_prewarm_zone
                    && app.get_webview_window("shelf").is_none()
                    && !state.shelf_creating.load(Ordering::Acquire)
                    && !platform::is_target_monitor_fullscreen(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    )
                {
                    state.mark_shelf_prewarmed();
                    ensure_shelf_window_async(app.clone());
                }
                prev_cx = Some(cx);

                // 展开态原生整架坐标感应区：覆盖整个相架宽带（188pt，含空白缝隙与边缘）；放大预览开启时覆盖整窗 460pt
                let active_left = if magnify_active {
                    rect.shelf_x
                } else {
                    right_edge - drawer_w
                };
                let in_shelf_area = cx >= active_left
                    && cx <= right_bound
                    && cy >= shelf_top - 24
                    && cy <= shelf_bottom + 24;

                // macOS 非激活 NSPanel 中 WKWebView 不会主动向未点击的 DOM 派发 mouseMoved，
                // 展开态由原生全局光标坐标以 60fps 驱动卡片物理摆正与放大预览，绝不抢占当前活跃应用焦点。
                #[cfg(target_os = "macos")]
                if visible {
                    let lx = cx - rect.shelf_x;
                    let ly = cy - rect.shelf_y;
                    let inside_win = lx >= 0
                        && lx <= rect.shelf_width
                        && ly >= 0
                        && ly <= rect.shelf_height
                        && in_shelf_area;
                    let next_pt = if inside_win {
                        (lx, ly, true)
                    } else {
                        (-1, -1, false)
                    };
                    if last_sent_pointer != Some(next_pt) {
                        last_sent_pointer = Some(next_pt);
                        if let Some(shelf) = app.get_webview_window("shelf") {
                            let _ = shelf.emit(
                                "snapshelf://shelf-pointer",
                                ShelfPointerPayload {
                                    x: next_pt.0,
                                    y: next_pt.1,
                                    inside: next_pt.2,
                                },
                            );
                        }
                        if !next_pt.2 {
                            state.shelf_hovered.store(false, Ordering::Relaxed);
                            state.shelf_magnify_active.store(false, Ordering::Relaxed);
                        }
                    }
                } else {
                    last_sent_pointer = None;
                }

                if visible {
                    #[cfg(target_os = "macos")]
                    {
                        next_sleep_ms = EDGE_POLL_MAC_OPEN_MS;
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        next_sleep_ms = EDGE_POLL_ACTIVE_MS;
                    }
                } else if near_edge {
                    next_sleep_ms = EDGE_POLL_ACTIVE_MS;
                }

                if !visible {
                    leave_at = None;
                    if in_hotzone {
                        let started = edge_enter_at.get_or_insert_with(Instant::now);
                        if started.elapsed() >= Duration::from_millis(EDGE_DEBOUNCE_MS) {
                            edge_enter_at = None;
                            if !platform::is_target_monitor_fullscreen(
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            ) {
                                set_shelf_open(&app, true);
                            }
                        }
                    } else {
                        edge_enter_at = None;
                    }
                } else {
                    edge_enter_at = None;
                    let creating = state.shelf_creating.load(Ordering::Acquire);
                    let within_open_grace = state.shelf_open_elapsed_ms() < SHELF_OPEN_GRACE_MS;
                    // 以原生光标区域 in_shelf_area / in_hotzone 为唯一停驻真相（in_shelf_area 已在放大台开启时扩展至全窗），
                    // 彻底根除 macOS 非激活 WKWebView 漏发 onMouseLeave 导致 hovered/magnify 粘连拖慢收起的问题
                    if creating || within_open_grace || in_shelf_area || in_hotzone {
                        leave_at = None;
                    } else {
                        let left_since = leave_at.get_or_insert_with(Instant::now);
                        if left_since.elapsed() >= Duration::from_millis(LEAVE_COLLAPSE_DELAY_MS) {
                            leave_at = None;
                            set_shelf_open(&app, false);
                        }
                    }
                }
            }

            tokio::time::sleep(Duration::from_millis(next_sleep_ms)).await;
        }
    });
}
