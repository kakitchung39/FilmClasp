use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
#[allow(unused_imports)]
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::sync::mpsc::UnboundedSender;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    Capture,
    ToggleShelf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

impl ParsedShortcut {
    pub fn parse(raw: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut meta = false;
        let mut main_key: Option<String> = None;

        for token in raw.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" => alt = true,
                "shift" => shift = true,
                "meta" | "cmd" | "command" | "super" | "win" => meta = true,
                other => main_key = Some(other.to_ascii_uppercase()),
            }
        }

        let key = main_key?;
        if !is_supported_key(&key) {
            return None;
        }
        let is_fkey = key.starts_with('F')
            && key[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n));
        if !ctrl && !alt && !shift && !meta && !is_fkey {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            meta,
            key,
        })
    }
}

fn is_supported_key(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        return b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'`';
    }
    if key == "SPACE" {
        return true;
    }
    if let Some(rest) = key.strip_prefix('F') {
        return rest.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n));
    }
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionStatusDto {
    pub platform: String,
    pub screen_recording: bool,
    pub accessibility_or_input: bool,
    /// 当前生效的全局热键引擎状态："dual" | "carbon" | "cgeventtap" | "win32" | "inactive"
    pub hotkey_engine: String,
}

/// 不可变配置快照（M13：读热路径短持锁，且保存前校验合法性与动作防撞车）
#[derive(Debug, Clone)]
pub struct HotkeyBindings {
    pub capture: Option<ParsedShortcut>,
    pub shelf: Option<ParsedShortcut>,
}

pub struct HotkeyController {
    bindings: RwLock<HotkeyBindings>,
    stop_flag: AtomicBool,
    paused: AtomicBool,
    last_capture_ms: AtomicU64,
    last_shelf_ms: AtomicU64,
}

impl HotkeyController {
    pub fn new(capture_raw: &str, shelf_raw: &str) -> Self {
        Self {
            bindings: RwLock::new(HotkeyBindings {
                capture: ParsedShortcut::parse(capture_raw),
                shelf: ParsedShortcut::parse(shelf_raw),
            }),
            stop_flag: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            last_capture_ms: AtomicU64::new(0),
            last_shelf_ms: AtomicU64::new(0),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn snapshot_bindings(&self) -> HotkeyBindings {
        self.bindings
            .read()
            .map(|g| g.clone())
            .unwrap_or(HotkeyBindings {
                capture: None,
                shelf: None,
            })
    }

    /// 双引擎去重窗口（180ms）：防止 Carbon RegisterEventHotKey 与 CGEventTap 同一次按键双触发
    pub fn claim_fire_slot(&self, action: HotkeyAction) -> bool {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let slot = match action {
            HotkeyAction::Capture => &self.last_capture_ms,
            HotkeyAction::ToggleShelf => &self.last_shelf_ms,
        };
        let prev = slot.load(Ordering::Acquire);
        if now_ms.saturating_sub(prev) < 180 {
            return false;
        }
        slot.compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    pub fn validate_pair(capture_raw: &str, shelf_raw: &str) -> Result<(), String> {
        let cap = ParsedShortcut::parse(capture_raw)
            .ok_or_else(|| format!("截屏快捷键格式不受支持: {capture_raw}"))?;
        let sh = ParsedShortcut::parse(shelf_raw)
            .ok_or_else(|| format!("相架快捷键格式不受支持: {shelf_raw}"))?;
        if cap == sh {
            return Err("截屏快捷键与相架快捷键不能相同".into());
        }
        Ok(())
    }

    pub fn update(&self, capture_raw: &str, shelf_raw: &str) -> Result<(), String> {
        Self::validate_pair(capture_raw, shelf_raw)?;
        let next = HotkeyBindings {
            capture: ParsedShortcut::parse(capture_raw),
            shelf: ParsedShortcut::parse(shelf_raw),
        };
        if let Ok(mut g) = self.bindings.write() {
            *g = next;
        }
        Ok(())
    }

    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
    }

    pub fn clear_stop(&self) {
        self.stop_flag.store(false, Ordering::Release);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop_flag.load(Ordering::Acquire)
    }

    pub fn match_shortcut(
        &self,
        ctrl: bool,
        alt: bool,
        shift: bool,
        meta: bool,
        key: &str,
    ) -> Option<HotkeyAction> {
        let Ok(g) = self.bindings.read() else {
            return None;
        };
        if let Some(s) = g.capture.as_ref() {
            if s.ctrl == ctrl && s.alt == alt && s.shift == shift && s.meta == meta && s.key == key {
                return Some(HotkeyAction::Capture);
            }
        }
        if let Some(s) = g.shelf.as_ref() {
            if s.ctrl == ctrl && s.alt == alt && s.shift == shift && s.meta == meta && s.key == key {
                return Some(HotkeyAction::ToggleShelf);
            }
        }
        None
    }
}

/// 所有 Windows WebView2 窗口共用的精简低内存启动参数（必须保持所有窗口完全一致，避免共享 UserDataFolder 建窗报错）：
/// 保留完整 GPU 硬件加速以保证 60fps 暗房动效，同时关闭与本地工具无关的翻译/BFCache/后台更新/投屏子系统，
/// 并收紧 V8 老生代堆上限以加速截屏大缓冲区回收、压低使用期峰值内存。
pub const WIN_WEBVIEW_LOW_MEM_ARGS: &str = concat!(
    "--disable-background-networking ",
    "--disable-component-update ",
    "--disable-default-apps ",
    "--disable-sync ",
    "--disable-gpu-shader-disk-cache ",
    "--disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints ",
    "--js-flags=--max-old-space-size=64"
);

pub fn trim_process_working_set() {
    #[cfg(target_os = "windows")]
    windows::trim_process_working_set();
}

pub fn init_platform_windows(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    macos::init_panels_and_vibrancy(app);

    #[cfg(target_os = "windows")]
    windows::init_windows_style_and_vibrancy(app);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = app;
}

pub fn configure_shelf_window_on_main(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    macos::configure_shelf_window_on_main(app, window);

    #[cfg(target_os = "windows")]
    {
        let _ = app;
        windows::configure_shelf_window(window);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, window);
}

pub fn configure_overlay_window_on_main(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    macos::configure_overlay_window_on_main(app, window);

    #[cfg(target_os = "windows")]
    {
        let _ = app;
        windows::configure_overlay_window(window);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, window);
}

/// 在当前主线程上下文内同步展示 Overlay（严禁再嵌套 run_on_main_thread，确保先 show/置顶/聚焦再 emit 事件）
pub fn show_overlay_on_current_main_thread(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        macos::show_overlay_panel_sync_on_main(app, true);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(settings) = app.get_webview_window("settings") {
            let _ = settings.set_always_on_top(false);
        }
        let _ = window.unminimize();
        let _ = window.set_always_on_top(true);
        let _ = window.show();
        let _ = window.set_focus();
        windows::bring_overlay_to_front(window);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// 跨平台安全展示 Overlay：若从后台线程调用则派发主线程
pub fn show_overlay_window(app: &AppHandle, window: &WebviewWindow) {
    let app_main = app.clone();
    let win_main = window.clone();
    let _ = app.run_on_main_thread(move || {
        show_overlay_on_current_main_thread(&app_main, &win_main);
    });
}

pub fn hide_overlay_window(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        macos::hide_overlay_panel_on_main(app);
    }

    #[cfg(target_os = "windows")]
    {
        let win = window.clone();
        let _ = app.run_on_main_thread(move || {
            windows::shrink_and_hide_overlay(&win);
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let win = window.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = win.hide();
        });
    }
}

pub fn hide_shelf_window(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        macos::hide_shelf_panel_on_main(app);
    }

    #[cfg(not(target_os = "macos"))]
    {
        let win = window.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = win.hide();
        });
    }
}

pub fn destroy_window(app: &AppHandle, label: &str) {
    #[cfg(target_os = "macos")]
    macos::destroy_panel_window_on_main(app, label);

    #[cfg(target_os = "windows")]
    windows::destroy_window_on_main(app, label);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.destroy();
        }
    }
}

pub fn set_overlay_ime_focus(app: &AppHandle, window: &WebviewWindow, active: bool) {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        macos::set_overlay_ime_focus_on_main(app, active);
    }

    #[cfg(target_os = "windows")]
    {
        let win = window.clone();
        let _ = app.run_on_main_thread(move || {
            if active {
                let _ = win.set_focus();
            }
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, window, active);
}

/// 在当前主线程上下文内同步非激活展示相架（消除嵌套 run_on_main_thread 顺序错位）
pub fn show_shelf_non_activating_on_current_main_thread(app: &AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        macos::show_shelf_panel_sync_on_main(app);
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app;
        windows::show_window_no_activate(window);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
        let _ = window.show();
    }
}

pub fn show_shelf_non_activating(app: &AppHandle, window: &WebviewWindow) {
    let app_main = app.clone();
    let win_main = window.clone();
    let _ = app.run_on_main_thread(move || {
        show_shelf_non_activating_on_current_main_thread(&app_main, &win_main);
    });
}

pub fn start_hotkey_listener(
    app: &AppHandle,
    controller: Arc<HotkeyController>,
    tx: UnboundedSender<HotkeyAction>,
) {
    controller.clear_stop();
    #[cfg(target_os = "macos")]
    {
        macos::register_carbon_hotkeys(app, controller.clone(), tx.clone());
        macos::spawn_cgevent_tap_listener(controller, tx);
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app;
        windows::spawn_ll_keyboard_hook_with_self_heal(controller, tx);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, controller, tx);
}

pub fn sync_platform_hotkeys(app: &AppHandle, controller: Arc<HotkeyController>) {
    #[cfg(target_os = "macos")]
    macos::refresh_carbon_hotkeys(app, controller);

    #[cfg(target_os = "windows")]
    {
        let _ = (app, controller);
        windows::refresh_win_hotkeys();
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, controller);
}

pub fn notify_platform_hotkeys_stop() {
    #[cfg(target_os = "windows")]
    windows::wake_hotkey_thread_for_stop();
}

pub fn cursor_position() -> Option<(i32, i32)> {
    #[cfg(target_os = "macos")]
    return macos::cursor_position();

    #[cfg(target_os = "windows")]
    return windows::cursor_position();

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None
}

/// 显式判断目标停靠屏幕是否被前台全屏窗口覆盖（避免副屏全屏误伤主屏相架）
pub fn is_target_monitor_fullscreen(mx: i32, my: i32, mw: i32, mh: i32) -> bool {
    #[cfg(target_os = "macos")]
    return macos::is_target_monitor_fullscreen(mx, my, mw, mh);

    #[cfg(target_os = "windows")]
    return windows::is_target_monitor_fullscreen(mx, my, mw, mh);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (mx, my, mw, mh);
        false
    }
}

pub fn check_permissions() -> PermissionStatusDto {
    #[cfg(target_os = "macos")]
    return macos::check_permissions();

    #[cfg(target_os = "windows")]
    return PermissionStatusDto {
        platform: "windows".into(),
        screen_recording: true,
        accessibility_or_input: true,
        hotkey_engine: "win32".into(),
    };

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    PermissionStatusDto {
        platform: "other".into(),
        screen_recording: true,
        accessibility_or_input: true,
        hotkey_engine: "inactive".into(),
    }
}

pub fn open_permission_settings(kind: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return macos::open_permission_settings(kind);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shortcut_parse_match_and_conflict() {
        assert!(HotkeyController::validate_pair("Alt+Shift+X", "Alt+Shift+X").is_err());
        assert!(HotkeyController::validate_pair("X", "Alt+Shift+S").is_err());
        assert!(HotkeyController::validate_pair("F2", "Alt+Shift+S").is_ok());

        let ctrl = HotkeyController::new("Alt+Shift+X", "Meta+Shift+S");
        assert_eq!(
            ctrl.match_shortcut(false, true, true, false, "X"),
            Some(HotkeyAction::Capture)
        );
        assert_eq!(
            ctrl.match_shortcut(false, false, true, true, "S"),
            Some(HotkeyAction::ToggleShelf)
        );
        assert_eq!(ctrl.match_shortcut(true, false, false, false, "X"), None);
    }
}
