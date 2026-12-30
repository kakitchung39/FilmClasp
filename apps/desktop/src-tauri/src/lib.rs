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
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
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
    get_capture_pixels, get_pending_capture, get_settings, get_shelf_open_state, get_sync_status,
    list_monitors, list_shelf_items, open_permission_settings, open_settings_window,
    prepare_drag_icon, probe_sync_server, relaunch_app, restart_hotkey_listener, run_capture_flow,
    set_hotkey_capture_paused, set_overlay_ime_focus, set_shelf_drag_lock, set_shelf_hovered,
    set_shelf_magnify_active, trigger_capture, update_settings, EVENT_SHELF_VISIBILITY_CHANGED,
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
const SHELF_OPEN_GRACE_MS: u128 = 900;
const LEAVE_COLLAPSE_DELAY_MS: u64 = 480;
const EDGE_POLL_ACTIVE_MS: u64 = 35;
const EDGE_POLL_IDLE_MS: u64 = 220;
const MONITOR_REFRESH_INTERVAL_SECS: u64 = 10;
const OVERLAY_IDLE_DESTROY_SECS: u64 = 20;
const SHELF_HIDE_ANIM_MS: u64 = 340;
const SHELF_IDLE_DESTROY_SECS: u64 = 45;

pub fn run() {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("snapshelf_desktop_lib=info,FilmClasp=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .try_init();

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
                overlay_idle_gen: AtomicU64::new(0),
                shelf_idle_gen: AtomicU64::new(0),
            });

            setup_tray(app.handle())?;

            platform::init_platform_windows(app.handle());
            reposition_shelf_window(app.handle());

            // 极致低占模式：冷启动不预热任何 WebView（0 WebKit/WebView2 常驻，纯 Rust 托盘/热键/同步运行），
            // 仅在首次按快捷键或触碰屏幕右侧边缘时按需创建，并在闲置 20s/45s 后自动彻底卸载。

            // 启动独立轻线程全局热键监听（含远控切回自愈）
            spawn_hotkey_pipeline(app.handle().clone(), hotkeys);

            // 启动低频右侧边缘触碰检测 & 目标屏全屏免打扰状态机
            spawn_edge_trigger_loop(app.handle().clone());

            // 启动后台两阶段同步引擎
            spawn_sync_worker(app.handle().clone(), sync_rx);

            info!("FilmClasp desktop initialized (0-WebView idle mode)");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            trigger_capture,
            get_pending_capture,
            get_capture_pixels,
            commit_capture,
            cancel_capture,
            set_overlay_ime_focus,
            get_shelf_open_state,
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

    let app_build = app.clone();
    let w = (init_w.max(64)) as f64;
    let h = (init_h.max(64)) as f64;
    let win = tokio::task::spawn_blocking(move || {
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
            builder = builder.additional_browser_args(platform::WIN_WEBVIEW2_LOW_MEM_ARGS);
        }
        builder
            .build()
            .map_err(|e| format!("failed to create overlay window: {e}"))
    })
    .await
    .map_err(|e| format!("overlay build task join error: {e}"))??;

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

/// Overlay 隐藏 20 秒无新截屏时自动销毁 WebView，释放全部浏览器与 GPU 进程内存
pub fn schedule_overlay_idle_destroy(app: &AppHandle) {
    let state = app.state::<AppState>();
    let gen = state.overlay_idle_gen.fetch_add(1, Ordering::AcqRel) + 1;
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(OVERLAY_IDLE_DESTROY_SECS)).await;
        let st = app_clone.state::<AppState>();
        if st.overlay_idle_gen.load(Ordering::Acquire) != gen {
            return;
        }
        if st.pending_capture.lock().map(|g| g.is_some()).unwrap_or(true) {
            return;
        }
        if app_clone.get_webview_window("overlay").is_some() {
            platform::destroy_window(&app_clone, "overlay");
            info!("Destroyed idle overlay WebView to reclaim memory");
        }
    });
}

/// 按需异步确保 Shelf 窗口就绪并精准贴边（保留 100% 透明与非激活风格）
pub async fn ensure_shelf_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("shelf") {
        return Ok(existing);
    }

    let state = app.state::<AppState>();
    let _guard = state.shelf_build_lock.lock().await;
    if let Some(existing) = app.get_webview_window("shelf") {
        return Ok(existing);
    }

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
    let win = tokio::task::spawn_blocking(move || {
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
            builder = builder.additional_browser_args(platform::WIN_WEBVIEW2_LOW_MEM_ARGS);
        }
        builder
            .build()
            .map_err(|e| format!("failed to create shelf window: {e}"))
    })
    .await
    .map_err(|e| format!("shelf build task join error: {e}"))??;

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
        let _ = tx.send(());
    });
    let _ = rx.await;

    Ok(win)
}

pub fn set_shelf_open(app: &AppHandle, open: bool) {
    let state = app.state::<AppState>();
    if state.is_shelf_visible() == open {
        return;
    }
    state.set_shelf_visible(open);
    let gen = state.shelf_idle_gen.fetch_add(1, Ordering::AcqRel) + 1;

    if open {
        state.mark_shelf_opened_now();
        if let Some(shelf) = app.get_webview_window("shelf") {
            // 45s 热期内复用已存在窗口：0ms 丝滑秒开
            let app_main = app.clone();
            let win_main = shelf.clone();
            let _ = app.run_on_main_thread(move || {
                let _ = win_main.set_ignore_cursor_events(false);
                platform::show_shelf_non_activating(&app_main, &win_main);
                let _ = win_main.emit(EVENT_SHELF_VISIBILITY_CHANGED, true);
            });
        } else {
            // 0 WebView 闲置态：异步按需重建窗口，前端挂载后经双 rAF 完整播完右侧弹性滑出动效
            let app_spawn = app.clone();
            tauri::async_runtime::spawn(async move {
                match ensure_shelf_window(&app_spawn).await {
                    Ok(shelf) => {
                        let st = app_spawn.state::<AppState>();
                        if !st.is_shelf_visible() {
                            return;
                        }
                        st.mark_shelf_opened_now();
                        let app_main = app_spawn.clone();
                        let win_main = shelf.clone();
                        let _ = app_spawn.run_on_main_thread(move || {
                            let _ = win_main.set_ignore_cursor_events(false);
                            platform::show_shelf_non_activating(&app_main, &win_main);
                            let _ = win_main.emit(EVENT_SHELF_VISIBILITY_CHANGED, true);
                        });
                    }
                    Err(err) => {
                        warn!("Failed to lazily build shelf window: {err}");
                        app_spawn.state::<AppState>().set_shelf_visible(false);
                    }
                }
            });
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

            // 1) 等待前端完整播完 320ms 平滑滑出收起动画后，再原生隐藏窗口；
            // 2) 若连续 45 秒未再次展开且未拖拽，彻底销毁 Shelf WebView，双端内存回落至纯 Rust 极低占用。
            let app_idle = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(SHELF_HIDE_ANIM_MS)).await;
                {
                    let st = app_idle.state::<AppState>();
                    if st.shelf_idle_gen.load(Ordering::Acquire) != gen || st.is_shelf_visible() {
                        return;
                    }
                }
                if let Some(w) = app_idle.get_webview_window("shelf") {
                    platform::hide_shelf_window(&app_idle, &w);
                }

                tokio::time::sleep(Duration::from_secs(SHELF_IDLE_DESTROY_SECS)).await;
                let st = app_idle.state::<AppState>();
                if st.shelf_idle_gen.load(Ordering::Acquire) != gen
                    || st.is_shelf_visible()
                    || st.is_shelf_drag_locked()
                {
                    return;
                }
                if app_idle.get_webview_window("shelf").is_some() {
                    platform::destroy_window(&app_idle, "shelf");
                    info!("Destroyed idle shelf WebView to reclaim memory");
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
        let st = app_clone.state::<AppState>();
        if st.is_shelf_visible()
            && !st.is_shelf_hovered()
            && !st.is_shelf_magnify_active()
            && !st.is_shelf_drag_locked()
            && st.shelf_open_elapsed_ms() >= 1900
        {
            set_shelf_open(&app_clone, false);
        }
    });
}

fn spawn_edge_trigger_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut edge_enter_at: Option<Instant> = None;
        let mut leave_at: Option<Instant> = None;
        let mut last_monitor_refresh = Instant::now();

        loop {
            let mut next_sleep_ms = EDGE_POLL_IDLE_MS;

            // 每 10 秒刷新一次停靠屏拓扑（降低空闲时系统显示枚举唤醒，热插拔显示器仍可自动贴边）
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
            let hovered = state.is_shelf_hovered();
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
                let (hotzone_w, proximity_w, drawer_w) = (
                    EDGE_HOTZONE_UNITS,
                    EDGE_PROXIMITY_UNITS,
                    SHELF_DRAWER_ACTIVE_WIDTH,
                );
                #[cfg(not(target_os = "macos"))]
                let (hotzone_w, proximity_w, drawer_w) = (
                    ((EDGE_HOTZONE_UNITS as f32) * rect.scale_factor).round() as i32,
                    ((EDGE_PROXIMITY_UNITS as f32) * rect.scale_factor).round() as i32,
                    ((SHELF_DRAWER_ACTIVE_WIDTH as f32) * rect.scale_factor).round() as i32,
                );

                let shelf_top = rect.shelf_y;
                let shelf_bottom = rect.shelf_y + rect.shelf_height;
                let near_edge = cx >= right_edge - proximity_w && cx <= right_bound;
                let in_hotzone = cx >= right_edge - hotzone_w
                    && cx <= right_bound
                    && cy >= shelf_top
                    && cy <= shelf_bottom;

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

                if visible || near_edge {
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
                    let within_open_grace = state.shelf_open_elapsed_ms() < SHELF_OPEN_GRACE_MS;
                    if within_open_grace || hovered || magnify_active || in_shelf_area || in_hotzone
                    {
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
