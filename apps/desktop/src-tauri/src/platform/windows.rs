use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use tauri::{AppHandle, Manager, PhysicalSize, WebviewWindow};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, SetProcessWorkingSetSize,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_F1, VK_F12, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, PostThreadMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, HHOOK, KBDLLHOOKSTRUCT, MSG, SW_SHOWNOACTIVATE,
    WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_SYSKEYDOWN,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use super::{HotkeyAction, HotkeyController, ParsedShortcut};

const HOTKEY_ID_CAPTURE: i32 = 1;
const HOTKEY_ID_SHELF: i32 = 2;
const WM_SYNC_HOTKEYS: u32 = WM_APP + 1;
const WM_STOP_HOOK_LOOP: u32 = WM_APP + 2;

#[derive(Clone)]
struct HookRuntime {
    controller: Arc<HotkeyController>,
    tx: UnboundedSender<HotkeyAction>,
}

/// 可热更新的全局运行时（修复 OnceLock 在 restart_hotkeys 后无法替换通道的问题）
static HOOK_RUNTIME: OnceLock<RwLock<Option<HookRuntime>>> = OnceLock::new();
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static CURRENT_KB_HOOK: std::cell::Cell<HHOOK> = const { std::cell::Cell::new(HHOOK(std::ptr::null_mut())) };
}

fn hook_runtime_lock() -> &'static RwLock<Option<HookRuntime>> {
    HOOK_RUNTIME.get_or_init(|| RwLock::new(None))
}

pub fn configure_shelf_window(shelf_win: &WebviewWindow) {
    apply_no_activate_style(shelf_win);
}

pub fn configure_overlay_window(overlay_win: &WebviewWindow) {
    if let Ok(hwnd) = overlay_win.hwnd() {
        unsafe {
            let raw = HWND(hwnd.0);
            let ex = GetWindowLongPtrW(raw, GWL_EXSTYLE);
            SetWindowLongPtrW(raw, GWL_EXSTYLE, ex | (WS_EX_TOOLWINDOW.0 as isize));
        }
    }
}

pub fn init_windows_style_and_vibrancy(app: &AppHandle) {
    // 保持 100% 透明无矩形 Mica 底板，既实现拟物浮空晾晒绳效果，又避免 Win 11 透明窗模糊掉帧
    if let Some(shelf_win) = app.get_webview_window("shelf") {
        configure_shelf_window(&shelf_win);
    }

    if let Some(overlay_win) = app.get_webview_window("overlay") {
        configure_overlay_window(&overlay_win);
    }
}

pub fn shrink_and_hide_overlay(window: &WebviewWindow) {
    let _ = window.hide();
    // 隐藏瞬间缩回 1×1，立刻释放 Chromium gpu-process 持有的全屏透明 DirectComposition 合成缓冲
    let _ = window.set_size(PhysicalSize::new(1, 1));
}

/// 通知 Windows 内核修剪主进程中已释放但滞留工作集的冷物理页（COM/图像编解码/初始化页），
/// 将冷态后台待机内存压回 ~0.4–1 MiB，不影响热键与 WSS 长连接实时响应。
pub fn trim_process_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

pub fn destroy_window_on_main(app: &AppHandle, label: &str) {
    let handle = app.clone();
    let label_owned = label.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Some(win) = handle.get_webview_window(&label_owned) {
            let _ = win.hide();
            let _ = win.destroy();
        }
    });
}

fn apply_no_activate_style(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let raw = HWND(hwnd.0);
            let ex = GetWindowLongPtrW(raw, GWL_EXSTYLE);
            let next = ex | (WS_EX_NOACTIVATE.0 as isize) | (WS_EX_TOOLWINDOW.0 as isize);
            SetWindowLongPtrW(raw, GWL_EXSTYLE, next);
        }
    }
}

pub fn show_window_no_activate(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let _ = ShowWindow(HWND(hwnd.0), SW_SHOWNOACTIVATE);
        }
    } else {
        let _ = window.show();
    }
}

/// 同步在主线程内将 Overlay 推至前台最顶层（避免设置窗口打开时压住 Overlay 或抢焦失败）
pub fn bring_overlay_to_front(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd.0));
        }
    }
}

fn win_modifiers(shortcut: &ParsedShortcut) -> HOT_KEY_MODIFIERS {
    let mut mods = MOD_NOREPEAT;
    if shortcut.alt {
        mods |= MOD_ALT;
    }
    if shortcut.ctrl {
        mods |= MOD_CONTROL;
    }
    if shortcut.shift {
        mods |= MOD_SHIFT;
    }
    if shortcut.meta {
        mods |= MOD_WIN;
    }
    mods
}

unsafe fn sync_registered_hotkeys(controller: &HotkeyController) {
    let _ = UnregisterHotKey(None, HOTKEY_ID_CAPTURE);
    let _ = UnregisterHotKey(None, HOTKEY_ID_SHELF);

    if controller.is_paused() {
        debug!("Windows RegisterHotKey temporarily paused during shortcut recording");
        return;
    }

    let bindings = controller.snapshot_bindings();
    let specs = [
        (HOTKEY_ID_CAPTURE, bindings.capture.as_ref(), "capture"),
        (HOTKEY_ID_SHELF, bindings.shelf.as_ref(), "shelf"),
    ];

    for (id, shortcut_opt, label) in specs {
        if let Some(shortcut) = shortcut_opt {
            if let Some(vk) = win_name_to_vk(&shortcut.key) {
                let mods = win_modifiers(shortcut);
                match RegisterHotKey(None, id, mods, vk) {
                    Ok(()) => {
                        debug!("Windows RegisterHotKey active for {label}: vk=0x{vk:X}");
                    }
                    Err(e) => {
                        warn!(
                            "Windows RegisterHotKey failed for {label} (key={}, fallback to WH_KEYBOARD_LL): {e}",
                            shortcut.key
                        );
                    }
                }
            }
        }
    }
}

/// 通知 Windows 热键线程重新同步 RegisterHotKey 绑定（修改快捷键或进入/退出录制态时调用）
pub fn refresh_win_hotkeys() {
    let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_SYNC_HOTKEYS, WPARAM(0), LPARAM(0));
        }
    }
}

/// 唤醒阻塞在 GetMessageW 的 Windows 热键线程以便干净退出
pub fn wake_hotkey_thread_for_stop() {
    let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_STOP_HOOK_LOOP, WPARAM(0), LPARAM(0));
        }
    }
}

/// Windows 双引擎全局热键线程：
/// - 主内核引擎：`RegisterHotKey` + `WM_HOTKEY`（不受同进程 WebView2 `settings` 焦点影响，极稳）；
/// - 增强钩子引擎：`WH_KEYBOARD_LL` + `EVENT_SYSTEM_FOREGROUND` 切窗自愈（负责远控切回与防抢占）；
/// - 双引擎共用 `HotkeyController::claim_fire_slot` 180ms 去重窗口，录制快捷键时支持平滑暂停/恢复。
pub fn spawn_ll_keyboard_hook_with_self_heal(
    controller: Arc<HotkeyController>,
    tx: UnboundedSender<HotkeyAction>,
) {
    if let Ok(mut guard) = hook_runtime_lock().write() {
        *guard = Some(HookRuntime {
            controller: controller.clone(),
            tx: tx.clone(),
        });
    }

    std::thread::Builder::new()
        .name("filmclasp-win-hotkey-hook".into())
        .spawn(move || unsafe {
            let tid = GetCurrentThreadId();
            HOOK_THREAD_ID.store(tid, Ordering::Release);

            sync_registered_hotkeys(&controller);
            reinstall_kb_hook_safely();

            let win_event_hook: HWINEVENTHOOK = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_changed_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            if win_event_hook.is_invalid() {
                warn!("SetWinEventHook failed; foreground self-heal disabled");
            }

            info!("Windows dual-engine hotkey loop started (RegisterHotKey + WH_KEYBOARD_LL)");
            let mut msg = MSG::default();
            loop {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret <= 0 || controller.is_stopped() {
                    if ret < 0 {
                        warn!("GetMessageW returned error ({ret}); exiting hook loop");
                    }
                    break;
                }

                match msg.message {
                    WM_HOTKEY => {
                        if !controller.is_paused() {
                            let action = match msg.wParam.0 as i32 {
                                HOTKEY_ID_CAPTURE => Some(HotkeyAction::Capture),
                                HOTKEY_ID_SHELF => Some(HotkeyAction::ToggleShelf),
                                _ => None,
                            };
                            if let Some(act) = action {
                                if controller.claim_fire_slot(act) {
                                    debug!("Windows WM_HOTKEY fired action={act:?}");
                                    let _ = tx.send(act);
                                }
                            }
                        }
                    }
                    WM_SYNC_HOTKEYS => {
                        sync_registered_hotkeys(&controller);
                    }
                    WM_STOP_HOOK_LOOP => {
                        break;
                    }
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }

            let _ = UnregisterHotKey(None, HOTKEY_ID_CAPTURE);
            let _ = UnregisterHotKey(None, HOTKEY_ID_SHELF);
            if !win_event_hook.is_invalid() {
                let _ = UnhookWinEvent(win_event_hook);
            }
            CURRENT_KB_HOOK.with(|cell| {
                let h = cell.get();
                if !h.is_invalid() {
                    let _ = UnhookWindowsHookEx(h);
                    cell.set(HHOOK(std::ptr::null_mut()));
                }
            });
            let _ = HOOK_THREAD_ID.compare_exchange(tid, 0, Ordering::AcqRel, Ordering::Acquire);
            info!("Windows dual-engine hotkey loop stopped cleanly");
        })
        .ok();
}

unsafe fn reinstall_kb_hook_safely() {
    match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0) {
        Ok(new_hook) => {
            CURRENT_KB_HOOK.with(|cell| {
                let old = cell.replace(new_hook);
                if !old.is_invalid() {
                    let _ = UnhookWindowsHookEx(old);
                }
            });
            debug!("Windows WH_KEYBOARD_LL reinstalled cleanly");
        }
        Err(e) => {
            warn!("Failed to reinstall WH_KEYBOARD_LL (keeping previous hook if active): {e}");
        }
    }
}

unsafe extern "system" fn foreground_changed_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    reinstall_kb_hook_safely();
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if let Some(key_name) = win_vk_to_name(info.vkCode) {
            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let meta = ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0);

            if let Ok(guard) = hook_runtime_lock().read() {
                if let Some(rt) = guard.as_ref() {
                    if !rt.controller.is_paused() {
                        if let Some(action) =
                            rt.controller.match_shortcut(ctrl, alt, shift, meta, key_name)
                        {
                            if rt.controller.claim_fire_slot(action) {
                                debug!("Windows WH_KEYBOARD_LL fired action={action:?} key={key_name}");
                                let _ = rt.tx.send(action);
                            }
                            return LRESULT(1);
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

pub fn cursor_position() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
    }
    Some((pt.x, pt.y))
}

/// 显式判断前台窗口是否全屏覆盖目标停靠屏四边（修复 H05，避免副屏全屏误伤主屏相架，
/// 并显式排除 Windows 桌面与任务栏窗口类，避免点击桌面空白处后误判全屏导致右侧相架滑不出）
pub fn is_target_monitor_fullscreen(mx: i32, my: i32, mw: i32, mh: i32) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return false;
        }
        let mut cls_buf = [0u16; 64];
        let cls_len = GetClassNameW(hwnd, &mut cls_buf) as usize;
        if cls_len > 0 {
            let class_name = String::from_utf16_lossy(&cls_buf[..cls_len]);
            if matches!(
                class_name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let target_right = mx + mw;
        let target_bottom = my + mh;
        rect.left <= mx
            && rect.top <= my
            && rect.right >= target_right
            && rect.bottom >= target_bottom
    }
}

fn win_vk_to_name(vk: u32) -> Option<&'static str> {
    if (0x41..=0x5A).contains(&vk) {
        const LETTERS: [&str; 26] = [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q",
            "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
        ];
        return Some(LETTERS[(vk - 0x41) as usize]);
    }
    if (0x30..=0x39).contains(&vk) {
        const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
        return Some(DIGITS[(vk - 0x30) as usize]);
    }
    if vk >= VK_F1.0 as u32 && vk <= VK_F12.0 as u32 {
        const FKEYS: [&str; 12] = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
        ];
        return Some(FKEYS[(vk - VK_F1.0 as u32) as usize]);
    }
    if vk == VK_SPACE.0 as u32 {
        return Some("SPACE");
    }
    if vk == 0xC0 {
        return Some("`");
    }
    None
}

fn win_name_to_vk(name: &str) -> Option<u32> {
    if name.len() == 1 {
        let b = name.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(b as u32);
        }
        if b == b'`' {
            return Some(0xC0);
        }
    }
    if name == "SPACE" {
        return Some(VK_SPACE.0 as u32);
    }
    if let Some(rest) = name.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=12).contains(&n) {
                return Some((VK_F1.0 as u32) + (n - 1));
            }
        }
    }
    None
}
