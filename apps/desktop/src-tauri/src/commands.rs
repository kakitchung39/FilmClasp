use std::sync::atomic::Ordering;
use std::time::Duration;

use snapshelf_protocol::{
    is_valid_item_id, CaptureItem, LocalFileState, RemoteImageStatus, SyncState,
};
use tauri::ipc::{InvokeBody, Request, Response};
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tracing::warn;

use crate::cache::{LocalShelfCache, ShelfItemView};
use crate::capture::{
    capture_focused_monitor, encode_lossless_png, encode_webp_thumbnail, list_monitors_dto,
    CaptureSessionMeta, MonitorInfoDto,
};
use crate::clipboard::{copy_png_file_to_clipboard, copy_rgba_to_clipboard};
use crate::config::{save_config, PublicAppSettings, SettingsPatch};
use crate::platform::{self, PermissionStatusDto};
use crate::state::{AppState, SyncStatusDto};
use crate::sync::{
    emit_shelf_updated, probe_sync_server as do_probe_server, update_sync_status,
    verify_server_connection, ServerProbeResult, SyncCommand,
};

pub const EVENT_CAPTURE_READY: &str = "snapshelf://capture-ready";
pub const EVENT_SHELF_VISIBILITY_CHANGED: &str = "snapshelf://shelf-visibility";
pub const EVENT_PERMISSION_REQUIRED: &str = "snapshelf://permission-required";
pub const EVENT_SETTINGS_SWITCH_TAB: &str = "snapshelf://settings-switch-tab";

/// 触发一次单屏聚焦定格截屏并按需拉起 Overlay 窗口：
/// - 0ms 在后台线程先抓取原始 RGBA 画面定格存进 pending_capture（绝不漏掉瞬间画面）；
/// - 异步按需确保 Overlay 窗口就绪（闲置 20s 后会自动销毁，连续截图期间复用热窗 0ms 秒开）；
/// - 单次主线程闭包严格顺序执行 定位 → 尺寸 → show/置顶/聚焦 → emit(EVENT_CAPTURE_READY)。
pub async fn run_capture_flow(app: &AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let perms = platform::check_permissions();
        if !perms.screen_recording {
            let _ = platform::macos::request_screen_capture_permission();
            let app_open = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = open_settings_window(app_open.clone(), Some("general".to_string())).await;
                let _ = app_open.emit(EVENT_PERMISSION_REQUIRED, "screen_recording");
            });
            return Err("未获得屏幕录制权限（若已在系统设置中开启开关，请点击设置页「重启生效」）".into());
        }
    }

    app.state::<AppState>().touch_ui_activity();

    let (cx, cy) = platform::cursor_position().unwrap_or((0, 0));

    // 双端冷态并行提速：若 Overlay 尚未创建，与 0ms 定格抓屏完全并行拉起透明隐藏窗，砍掉 ~100-150ms 串行等待
    let (pending, overlay) = if let Some(existing) = app.get_webview_window("overlay") {
        let pending = tokio::task::spawn_blocking(move || capture_focused_monitor(cx, cy))
            .await
            .map_err(|e| format!("capture task join error: {e}"))??;
        (pending, existing)
    } else {
        let cap_fut = tokio::task::spawn_blocking(move || capture_focused_monitor(cx, cy));
        let win_fut = crate::ensure_overlay_window(app, 64, 64);
        let (cap_join, win_res) = tokio::join!(cap_fut, win_fut);
        let pending = cap_join.map_err(|e| format!("capture task join error: {e}"))??;
        let win = win_res?;
        (pending, win)
    };

    let meta = pending.meta.clone();
    let mon_x = pending.monitor_x;
    let mon_y = pending.monitor_y;
    let mon_w = pending.monitor_width;
    let mon_h = pending.monitor_height;
    let pix_w = pending.meta.pixel_width;
    let pix_h = pending.meta.pixel_height;

    {
        let state = app.state::<AppState>();
        state.touch_ui_activity();
        let mut guard = state.pending_capture.lock().unwrap();
        *guard = Some(pending);
    }

    let win_for_main = overlay.clone();
    let meta_for_emit = meta.clone();

    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = (pix_w, pix_h);
            // macOS xcap Monitor 返回逻辑点 (pt)，窗口几何统一用 LogicalPosition / LogicalSize
            let _ = win_for_main.set_position(LogicalPosition::new(mon_x as f64, mon_y as f64));
            let _ = win_for_main.set_size(LogicalSize::new(mon_w as f64, mon_h as f64));
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (mon_w, mon_h);
            // Windows 先移动至目标屏再设置物理尺寸，防止跨屏 WM_DPICHANGED 二次缩放
            let _ = win_for_main.set_position(PhysicalPosition::new(mon_x, mon_y));
            let _ = win_for_main.set_size(PhysicalSize::new(pix_w, pix_h));
        }
        // 推送 capture-ready；前端完成首帧 Canvas 绘制后立即回调 overlay_frame_ready 亮窗，确保 0 白屏闪烁
        let _ = win_for_main.emit(EVENT_CAPTURE_READY, meta_for_emit);
    });
    Ok(())
}

#[tauri::command]
pub async fn trigger_capture(app: AppHandle) -> Result<(), String> {
    run_capture_flow(&app).await
}

/// 供冷重建出来的 Overlay 前端挂载完毕后主动拉取当前已定格的截屏会话，100% 消除冷启动事件竞态
#[tauri::command]
pub fn get_pending_capture_meta(state: State<'_, AppState>) -> Option<CaptureSessionMeta> {
    state
        .pending_capture
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|p| p.meta.clone()))
}

/// 前端完成首帧 Canvas 绘制后通知后端亮出 Overlay（保证双端唤醒 0 白屏闪烁、动效与取景器完整呈现）
#[tauri::command]
pub fn overlay_frame_ready(app: AppHandle, state: State<'_, AppState>, session_id: String) {
    let is_active = {
        let guard = state.pending_capture.lock().unwrap();
        guard
            .as_ref()
            .is_some_and(|p| p.meta.session_id == session_id)
    };
    if !is_active {
        return;
    }
    state.touch_ui_activity();
    if let Some(overlay) = app.get_webview_window("overlay") {
        let app_main = app.clone();
        let win_main = overlay.clone();
        let _ = app.run_on_main_thread(move || {
            platform::show_overlay_on_current_main_thread(&app_main, &win_main);
        });
    }
}

/// 冷态刚挂载的 Shelf 前端拉完条目后通知后端，直接返回是否立即展开（砍掉多余 Rust->JS 往返）
#[tauri::command]
pub fn notify_shelf_ready(app: AppHandle, state: State<'_, AppState>) -> bool {
    if !state.is_shelf_visible() {
        return false;
    }
    state.touch_ui_activity();
    state.mark_shelf_opened_now();
    // 若仍在执行主线程 NSPanel 转换与贴边定位，由 ensure_shelf_window 收尾时统一亮窗，避免抢先在默认坐标闪烁
    if state.shelf_creating.load(Ordering::Acquire) {
        return true;
    }
    if let Some(shelf) = app.get_webview_window("shelf") {
        let app_main = app.clone();
        let win_main = shelf.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = win_main.set_ignore_cursor_events(false);
            platform::show_shelf_non_activating_on_current_main_thread(&app_main, &win_main);
        });
    }
    true
}

/// 以原始二进制 Response 零拷贝直传当前定格帧 RGBA 像素（take 移交所有权，消除 31.6 MiB 克隆）
#[tauri::command]
pub fn get_capture_pixels(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<Response, String> {
    let mut guard = state.pending_capture.lock().unwrap();
    let Some(pending) = guard.as_mut() else {
        return Err("no active capture session".into());
    };
    if pending.meta.session_id != session_id {
        return Err("capture session expired".into());
    }
    let pixels = pending
        .rgba_pixels
        .take()
        .ok_or_else(|| "capture pixels already consumed".to_string())?;
    Ok(Response::new(pixels))
}

/// 异步原始二进制提交截屏（彻底修复 H06 同步阻塞 & H07 31MiB JSON 序列化 & H08 过期提交）：
/// - 前端直接以顶层 Uint8Array/ArrayBuffer 作为 Raw IPC Body 发送；
/// - 元数据经 Header (`x-session-id`, `x-width`, `x-height`) 传递；
/// - 先校验 session 合法性，通过后立刻隐藏 Overlay；剪贴板、WebP 缩略图、PNG 编码全部异步后台执行。
#[tauri::command]
pub async fn commit_capture(
    app: AppHandle,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<ShelfItemView, String> {
    let session_id = request
        .headers()
        .get("x-session-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "missing x-session-id header".to_string())?
        .to_string();
    let width: u32 = request
        .headers()
        .get("x-width")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| "invalid x-width header".to_string())?;
    let height: u32 = request
        .headers()
        .get("x-height")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| "invalid x-height header".to_string())?;

    let rgba: Vec<u8> = match request.body() {
        InvokeBody::Raw(bytes) => bytes.clone(),
        InvokeBody::Json(_) => return Err("commit_capture requires raw binary RGBA body".into()),
    };

    // H08：先严格校验 session_id，不匹配直接拒绝且不隐藏当前新会话的 Overlay
    state.touch_ui_activity();
    {
        let mut guard = state.pending_capture.lock().unwrap();
        if guard.as_ref().map(|p| p.meta.session_id.as_str()) != Some(session_id.as_str()) {
            return Err("capture session expired or superseded".into());
        }
        *guard = None;
    }

    if let Some(overlay) = app.get_webview_window("overlay") {
        platform::hide_overlay_window(&app, &overlay);
    }

    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if rgba.len() != expected_len || width == 0 || height == 0 {
        return Err("invalid RGBA dimensions".into());
    }

    let item_id = snapshelf_protocol::new_item_id();
    let created_at = chrono::Utc::now().timestamp_millis();
    let epoch = state.current_cache_epoch();
    let (device_id, sync_enabled) = {
        let cfg = state.config.read().unwrap();
        (cfg.device_id.clone(), cfg.is_sync_configured())
    };
    let (thumb_path, image_path) = {
        let cache = state.cache.lock().unwrap();
        (cache.thumb_path(&item_id)?, cache.image_path(&item_id)?)
    };

    let rgba_arc = std::sync::Arc::new(rgba);

    // 1. 在后台阻塞线程池并发生成缩略图并写入剪贴板，避免阻塞 IPC 主线程
    let rgba_thumb = rgba_arc.clone();
    let thumb_path_clone = thumb_path.clone();
    let thumb_bytes_task = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let thumb_bytes = encode_webp_thumbnail(width, height, &rgba_thumb)?;
        LocalShelfCache::write_bytes_atomic(&thumb_path_clone, &thumb_bytes)
            .map_err(|e| format!("failed to persist thumbnail: {e}"))
    });

    let rgba_clip = rgba_arc.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(err) = copy_rgba_to_clipboard(width, height, &rgba_clip) {
            warn!("Clipboard write failed: {err}");
        }
    });

    thumb_bytes_task
        .await
        .map_err(|e| format!("thumbnail worker panicked: {e}"))??;

    // 2. 入本地缓存（纯本地标 LocalOnly，已连服务器标 PendingThumb）
    let initial_sync = if sync_enabled {
        SyncState::PendingThumb
    } else {
        SyncState::LocalOnly
    };
    let item = CaptureItem {
        id: item_id.clone(),
        created_at,
        width,
        height,
        device_id,
        remote_status: RemoteImageStatus::Uploading,
        local_file_state: LocalFileState::Encoding,
        sync_state: initial_sync,
    };

    let view = {
        let mut cache = state.cache.lock().unwrap();
        let (v, _) = cache.insert_local_item(item)?;
        v
    };
    emit_shelf_updated(&app);
    crate::peek_shelf_temporarily(&app);

    if sync_enabled {
        let _ = state.sync_tx.send(SyncCommand::AdvanceUpload {
            item_id: item_id.clone(),
        });
    }

    // 3. 后台无损 PNG 编码落盘 -> 标记 LocalFileState::Ready -> 推进 Stage 2 上传
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        let png_res = encode_lossless_png(width, height, &rgba_arc);
        let st = app_bg.state::<AppState>();
        if st.current_cache_epoch() != epoch {
            return;
        }
        match png_res {
            Ok(png_bytes) => {
                // 落盘前复核条目未被用户删除
                let still_exists = st.cache.lock().unwrap().contains(&item_id);
                if !still_exists {
                    return;
                }
                if let Err(err) = LocalShelfCache::write_bytes_atomic(&image_path, &png_bytes) {
                    warn!("Failed to write PNG {item_id}: {err}");
                    let _ = st.cache.lock().unwrap().set_local_file_state(&item_id, LocalFileState::Failed);
                    emit_shelf_updated(&app_bg);
                    return;
                }
                let updated = {
                    let mut cache = st.cache.lock().unwrap();
                    if cache.contains(&item_id) {
                        cache.set_local_file_state(&item_id, LocalFileState::Ready);
                        true
                    } else {
                        let _ = std::fs::remove_file(&image_path);
                        false
                    }
                };
                if updated {
                    emit_shelf_updated(&app_bg);
                    if sync_enabled {
                        let _ = st.sync_tx.send(SyncCommand::AdvanceUpload { item_id });
                    }
                }
            }
            Err(err) => {
                warn!("PNG encode failed for {item_id}: {err}");
                let _ = st.cache.lock().unwrap().set_local_file_state(&item_id, LocalFileState::Failed);
                emit_shelf_updated(&app_bg);
            }
        }
    });

    Ok(view)
}

#[tauri::command]
pub fn cancel_capture(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    state.touch_ui_activity();
    let matched = {
        let mut guard = state.pending_capture.lock().unwrap();
        if guard.as_ref().map(|p| p.meta.session_id.as_str()) == Some(session_id.as_str()) {
            *guard = None;
            true
        } else {
            false
        }
    };
    // 只有匹配当前活跃会话才隐藏 Overlay，防止旧会话 cancel 误关新截屏
    if matched {
        if let Some(overlay) = app.get_webview_window("overlay") {
            platform::hide_overlay_window(&app, &overlay);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_overlay_ime_focus(app: AppHandle, active: bool) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        platform::set_overlay_ime_focus(&app, &overlay, active);
    }
}

#[tauri::command]
pub fn list_shelf_items(state: State<'_, AppState>) -> Vec<ShelfItemView> {
    state.cache.lock().unwrap().list_views()
}

/// 点击复制：校验 ID 后若原图正在编码/下载，短等待最多 5 秒后写入剪贴板
#[tauri::command]
pub async fn copy_shelf_item(id: String, state: State<'_, AppState>) -> Result<(), String> {
    if !is_valid_item_id(&id) {
        return Err("无效的截图 ID".into());
    }
    let (image_path, exists_in_cache) = {
        let cache = state.cache.lock().unwrap();
        (cache.image_path(&id)?, cache.contains(&id))
    };
    if !exists_in_cache {
        return Err("截图已不存在".into());
    }

    if !image_path.exists() {
        let _ = state
            .sync_tx
            .send(SyncCommand::EnsureImageDownloaded { item_id: id.clone() });

        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if image_path.exists() {
                break;
            }
        }
    }

    if !image_path.exists() {
        return Err("原图仍在同步中，请稍后再试".into());
    }

    tokio::task::spawn_blocking(move || copy_png_file_to_clipboard(&image_path))
        .await
        .map_err(|e| format!("clipboard task failed: {e}"))?
}

#[tauri::command]
pub fn delete_shelf_item(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if !is_valid_item_id(&id) {
        return Err("无效的截图 ID".into());
    }
    let sync_enabled = state.config.read().unwrap().is_sync_configured();
    let removed = {
        let mut cache = state.cache.lock().unwrap();
        cache.remove_item(&id, sync_enabled)
    };
    if removed {
        emit_shelf_updated(&app);
        if sync_enabled {
            let _ = state.sync_tx.send(SyncCommand::DeleteItem { item_id: id });
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_shelf_drag_lock(state: State<'_, AppState>, locked: bool) {
    state.touch_ui_activity();
    state.shelf_drag_locked.store(locked, Ordering::Relaxed);
}

#[tauri::command]
pub fn set_shelf_hovered(state: State<'_, AppState>, hovered: bool) {
    state.touch_ui_activity();
    state.shelf_hovered.store(hovered, Ordering::Relaxed);
}

#[tauri::command]
pub fn set_shelf_magnify_active(state: State<'_, AppState>, active: bool) {
    state.touch_ui_activity();
    state.shelf_magnify_active.store(active, Ordering::Relaxed);
}

/// 为原生跨应用拖出准备紧凑 PNG 拖拽缩略图（避免 macOS NSImage 无法读取 WebP 或按 4K 原图尺寸放大）
#[tauri::command]
pub async fn prepare_drag_icon(id: String, state: State<'_, AppState>) -> Result<String, String> {
    if !is_valid_item_id(&id) {
        return Err("无效的截图 ID".into());
    }
    let (thumb_path, image_path, drag_icon_path) = {
        let cache = state.cache.lock().unwrap();
        if !cache.contains(&id) {
            return Err("截图已不存在".into());
        }
        (
            cache.thumb_path(&id)?,
            cache.image_path(&id)?,
            cache.drag_icon_path(&id)?,
        )
    };
    if drag_icon_path.exists() {
        return Ok(drag_icon_path.to_string_lossy().to_string());
    }

    let out_path = drag_icon_path.clone();
    tokio::task::spawn_blocking(move || -> Result<String, String> {
        let source_path = if thumb_path.exists() {
            thumb_path
        } else if image_path.exists() {
            image_path
        } else {
            return Err("截图文件尚未就绪".into());
        };
        let img = image::open(&source_path)
            .map_err(|e| format!("failed to decode drag preview source: {e}"))?;
        let resized = img.thumbnail(160, 160);
        let mut buf = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut buf);
        resized
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| format!("failed to encode drag icon png: {e}"))?;
        LocalShelfCache::write_bytes_atomic(&out_path, &buf)
            .map_err(|e| format!("failed to write drag icon png: {e}"))?;
        Ok(out_path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("drag icon task failed: {e}"))?
}

/// 点击 460px 透明窗口左侧空白区时立即收起相架并恢复鼠标穿透，避免误挡背景应用点击
#[tauri::command]
pub fn collapse_shelf_now(app: AppHandle, state: State<'_, AppState>) {
    state.shelf_hovered.store(false, Ordering::Relaxed);
    state.shelf_magnify_active.store(false, Ordering::Relaxed);
    if !state.is_shelf_drag_locked() {
        crate::set_shelf_open(&app, false);
    }
}

/// 异步创建设置窗口（支持直达 "general" 或 "sync" 标签页，彻底修复 C06 Windows 同步创建 WebView 死锁）
#[tauri::command]
pub async fn open_settings_window(app: AppHandle, tab: Option<String>) -> Result<(), String> {
    app.state::<AppState>().touch_ui_activity();
    let target_tab = match tab.as_deref() {
        Some("sync") => "sync",
        _ => "general",
    };

    if let Some(existing) = app.get_webview_window("settings") {
        let win = existing.clone();
        let tab_emit = target_tab.to_string();
        let _ = app.run_on_main_thread(move || {
            let _ = win.show();
            let _ = win.set_focus();
            let _ = win.emit(EVENT_SETTINGS_SWITCH_TAB, tab_emit);
        });
        return Ok(());
    }

    let state = app.state::<AppState>();
    if state
        .settings_opening
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(());
    }

    let app_clone = app.clone();
    let url_path = if target_tab == "sync" {
        "settings.html?tab=sync"
    } else {
        "settings.html"
    };
    let build_res = tokio::task::spawn_blocking(move || {
        #[allow(unused_mut)]
        let mut builder =
            WebviewWindowBuilder::new(&app_clone, "settings", WebviewUrl::App(url_path.into()))
                .title("FilmClasp 影夹")
                .inner_size(390.0, 520.0)
                .resizable(false)
                .center();
        #[cfg(target_os = "windows")]
        {
            builder = builder.additional_browser_args(platform::WIN_WEBVIEW_LOW_MEM_ARGS);
        }
        builder
            .build()
            .map(|_| ())
            .map_err(|e| format!("failed to open settings window: {e}"))
    })
    .await
    .map_err(|e| format!("settings task join error: {e}"))?;

    state.settings_opening.store(false, Ordering::Release);
    build_res
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> PublicAppSettings {
    state.config.read().unwrap().to_public()
}

#[tauri::command]
pub fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<PublicAppSettings, String> {
    let autostart_changed = patch.autostart;
    let limit_changed = patch.shelf_limit;

    let (public, auth_invalidated) = {
        let mut cfg = state.config.write().unwrap();
        let mut candidate = cfg.clone();
        let invalidated = candidate.apply_patch(patch);
        // M13：校验双快捷键合法性与不重绑
        platform::HotkeyController::validate_pair(
            &candidate.capture_shortcut,
            &candidate.shelf_shortcut,
        )?;
        save_config(&state.data_dir, &candidate)
            .map_err(|e| format!("save config failed: {e}"))?;
        state
            .hotkeys
            .update(&candidate.capture_shortcut, &candidate.shelf_shortcut)?;
        *cfg = candidate;
        (cfg.to_public(), invalidated)
    };

    // 同步刷新 macOS Carbon RegisterEventHotKey 绑定，确保新快捷键免辅助权限即刻生效
    platform::sync_platform_hotkeys(&app, state.hotkeys.clone());

    if auth_invalidated {
        state.switch_cache_namespace()?;
        emit_shelf_updated(&app);
        let configured = !public.server_url.trim().is_empty();
        update_sync_status(&app, false, configured, public.server_url.clone(), None);
        let _ = state.sync_tx.send(if configured {
            SyncCommand::Reconnect
        } else {
            SyncCommand::Disconnect
        });
    }

    if let Some(enabled) = autostart_changed {
        let manager = app.autolaunch();
        let _ = if enabled {
            manager.enable()
        } else {
            manager.disable()
        };
    }

    if let Some(limit) = limit_changed {
        let clamped = snapshelf_protocol::clamp_shelf_limit(limit);
        {
            let mut cache = state.cache.lock().unwrap();
            cache.set_limit(clamped);
        }
        emit_shelf_updated(&app);
        if state.config.read().unwrap().is_sync_configured() {
            let _ = state
                .sync_tx
                .send(SyncCommand::UpdateShelfLimit { shelf_limit: clamped });
        }
    }

    crate::reposition_shelf_window(&app);
    Ok(public)
}

#[tauri::command]
pub fn list_monitors() -> Result<Vec<MonitorInfoDto>, String> {
    list_monitors_dto()
}

#[tauri::command]
pub fn check_permissions() -> PermissionStatusDto {
    platform::check_permissions()
}

#[tauri::command]
pub fn open_permission_settings(kind: String) -> Result<(), String> {
    platform::open_permission_settings(&kind)
}

/// 设置页进入/退出「录制新快捷键」状态时临时暂停或恢复全局热键拦截，其余时段即使设置窗打开也保持热键生效
#[tauri::command]
pub fn set_hotkey_capture_paused(app: AppHandle, state: State<'_, AppState>, paused: bool) {
    state.hotkeys.set_paused(paused);
    platform::sync_platform_hotkeys(&app, state.hotkeys.clone());
}

/// 供 macOS / Windows 用户手动重建热键监听线程
#[tauri::command]
pub fn restart_hotkey_listener(app: AppHandle) -> Result<(), String> {
    crate::restart_hotkeys(&app);
    Ok(())
}

#[tauri::command]
pub async fn connect_sync_server(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    cert_fingerprint: String,
) -> Result<SyncStatusDto, String> {
    let settings = verify_server_connection(&server_url, &cert_fingerprint).await?;

    let normalized_url = server_url.trim().trim_end_matches('/').to_string();
    {
        let mut cfg = state.config.write().unwrap();
        cfg.server_url = normalized_url.clone();
        cfg.cert_fingerprint = cert_fingerprint.trim().to_string();
        cfg.shelf_limit = snapshelf_protocol::clamp_shelf_limit(settings.shelf_limit);
        save_config(&state.data_dir, &cfg).map_err(|e| format!("save config failed: {e}"))?;
    }

    // 切换到该服务器独立缓存命名空间，杜绝纯本地存量截图误传
    state.switch_cache_namespace()?;
    emit_shelf_updated(&app);
    update_sync_status(&app, false, true, normalized_url, None);
    crate::refresh_tray_sync_label(true);

    let _ = state.sync_tx.send(SyncCommand::Reconnect);
    Ok(state.snapshot_sync_status())
}

#[tauri::command]
pub async fn disconnect_sync_server(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SyncStatusDto, String> {
    {
        let mut cfg = state.config.write().unwrap();
        cfg.server_url.clear();
        cfg.cert_fingerprint.clear();
        save_config(&state.data_dir, &cfg).map_err(|e| format!("save config failed: {e}"))?;
    }

    state.switch_cache_namespace()?;
    emit_shelf_updated(&app);
    update_sync_status(&app, false, false, String::new(), None);
    crate::refresh_tray_sync_label(false);
    let _ = state.sync_tx.send(SyncCommand::Disconnect);

    Ok(state.snapshot_sync_status())
}

#[tauri::command]
pub fn get_sync_status(state: State<'_, AppState>) -> SyncStatusDto {
    state.snapshot_sync_status()
}

#[tauri::command]
pub async fn probe_sync_server(server_url: String) -> Result<ServerProbeResult, String> {
    do_probe_server(&server_url).await
}

#[tauri::command]
pub fn force_sync_now(state: State<'_, AppState>) -> SyncStatusDto {
    if state.config.read().unwrap().is_sync_configured() {
        let _ = state.sync_tx.send(SyncCommand::ReconcileNow);
    }
    state.snapshot_sync_status()
}

/// 一键重启应用（用于 macOS 开启「屏幕录制」开关后立即让新权限对进程生效）
#[tauri::command]
pub fn relaunch_app(app: AppHandle) {
    app.state::<AppState>().hotkeys.request_stop();
    app.restart();
}
