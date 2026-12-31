use std::ffi::c_void;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::runloop::{kCFRunLoopCommonModes, kCFRunLoopDefaultMode, CFRunLoop};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType, EventField,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::window::{
    create_description_from_array, create_window_list, kCGNullWindowID, kCGWindowAlpha,
    kCGWindowBounds, kCGWindowLayer, kCGWindowListExcludeDesktopElements,
    kCGWindowListOptionOnScreenOnly, kCGWindowOwnerPID,
};
use tauri::{AppHandle, LogicalSize, Manager, WebviewWindow};
use tauri_nspanel::{
    tauri_panel, CollectionBehavior, ManagerExt, PanelLevel, StyleMask, TrackingAreaOptions,
    WebviewWindowExt,
};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};

use super::{HotkeyAction, HotkeyController, ParsedShortcut, PermissionStatusDto};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        in_target: *mut c_void,
        in_handler: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        in_hotkey_code: u32,
        in_hotkey_modifiers: u32,
        in_hotkey_id: EventHotKeyID,
        in_target: *mut c_void,
        in_options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(in_hotkey: *mut c_void) -> i32;
    fn GetEventParameter(
        in_event: *mut c_void,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: usize,
        out_actual_size: *mut usize,
        out_data: *mut c_void,
    ) -> i32;
}

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const FILMCLASP_HOTKEY_SIG: u32 = u32::from_be_bytes(*b"FCLP");
const CARBON_CMD_KEY: u32 = 1 << 8;
const CARBON_SHIFT_KEY: u32 = 1 << 9;
const CARBON_OPTION_KEY: u32 = 1 << 11;
const CARBON_CONTROL_KEY: u32 = 1 << 12;

struct CarbonHotkeyState {
    handler_installed: bool,
    registered_refs: Vec<usize>,
    controller: Option<Arc<HotkeyController>>,
    tx: Option<UnboundedSender<HotkeyAction>>,
}

static CARBON_STATE: OnceLock<Mutex<CarbonHotkeyState>> = OnceLock::new();
static CARBON_ACTIVE: AtomicBool = AtomicBool::new(false);
static CGEVENT_ACTIVE: AtomicBool = AtomicBool::new(false);

fn carbon_state() -> &'static Mutex<CarbonHotkeyState> {
    CARBON_STATE.get_or_init(|| {
        Mutex::new(CarbonHotkeyState {
            handler_installed: false,
            registered_refs: Vec::new(),
            controller: None,
            tx: None,
        })
    })
}

extern "C" fn carbon_hotkey_handler(
    _next_handler: *mut c_void,
    event: *mut c_void,
    _user_data: *mut c_void,
) -> i32 {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            ptr::null_mut(),
            (&mut hk_id as *mut EventHotKeyID).cast::<c_void>(),
        )
    };
    if status != 0 || hk_id.signature != FILMCLASP_HOTKEY_SIG {
        return -9874; // eventNotHandledErr
    }

    let action = match hk_id.id {
        1 => Some(HotkeyAction::Capture),
        2 => Some(HotkeyAction::ToggleShelf),
        _ => None,
    };

    if let Some(action) = action {
        if let Ok(guard) = carbon_state().lock() {
            let paused = guard
                .controller
                .as_ref()
                .is_some_and(|c| c.is_paused());
            if paused {
                return -9874;
            }
            let should_send = guard
                .controller
                .as_ref()
                .map_or(true, |c| c.claim_fire_slot(action));
            if should_send {
                if let Some(tx) = guard.tx.as_ref() {
                    let _ = tx.send(action);
                }
            }
        }
    }
    0
}

fn carbon_modifiers(shortcut: &ParsedShortcut) -> u32 {
    let mut mods = 0u32;
    if shortcut.meta {
        mods |= CARBON_CMD_KEY;
    }
    if shortcut.shift {
        mods |= CARBON_SHIFT_KEY;
    }
    if shortcut.alt {
        mods |= CARBON_OPTION_KEY;
    }
    if shortcut.ctrl {
        mods |= CARBON_CONTROL_KEY;
    }
    mods
}

fn apply_carbon_bindings_on_main(controller: &Arc<HotkeyController>) {
    let bindings = controller.snapshot_bindings();
    let Ok(mut guard) = carbon_state().lock() else {
        return;
    };

    unsafe {
        let target = GetApplicationEventTarget();
        if !guard.handler_installed {
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref: *mut c_void = ptr::null_mut();
            let status = InstallEventHandler(
                target,
                carbon_hotkey_handler,
                1,
                &spec,
                ptr::null_mut(),
                &mut handler_ref,
            );
            if status == 0 {
                guard.handler_installed = true;
            } else {
                warn!("InstallEventHandler for Carbon hotkeys failed: OSStatus={status}");
            }
        }

        for raw_ptr in guard.registered_refs.drain(..) {
            let _ = UnregisterEventHotKey(raw_ptr as *mut c_void);
        }

        if controller.is_paused() {
            CARBON_ACTIVE.store(false, Ordering::Release);
            return;
        }

        let mut registered_count = 0usize;
        let specs = [
            (1u32, bindings.capture.as_ref(), "capture"),
            (2u32, bindings.shelf.as_ref(), "shelf"),
        ];
        for (id, shortcut_opt, label) in specs {
            if let Some(shortcut) = shortcut_opt {
                if let Some(keycode) = mac_name_to_keycode(&shortcut.key) {
                    let mods = carbon_modifiers(shortcut);
                    let hk_id = EventHotKeyID {
                        signature: FILMCLASP_HOTKEY_SIG,
                        id,
                    };
                    let mut hk_ref: *mut c_void = ptr::null_mut();
                    let status =
                        RegisterEventHotKey(keycode, mods, hk_id, target, 0, &mut hk_ref);
                    if status == 0 && !hk_ref.is_null() {
                        guard.registered_refs.push(hk_ref as usize);
                        registered_count += 1;
                    } else {
                        warn!(
                            "Carbon RegisterEventHotKey failed for {label} ({}+{}): OSStatus={status}",
                            mods, shortcut.key
                        );
                    }
                }
            }
        }
        CARBON_ACTIVE.store(registered_count > 0, Ordering::Release);
        if registered_count > 0 {
            info!("macOS Carbon RegisterEventHotKey active ({registered_count} bindings)");
        }
    }
}

/// 主热键引擎（Carbon RegisterEventHotKey）：免辅助功能权限、兼容远控输入注入，开机即用
pub fn register_carbon_hotkeys(
    app: &AppHandle,
    controller: Arc<HotkeyController>,
    tx: UnboundedSender<HotkeyAction>,
) {
    if let Ok(mut guard) = carbon_state().lock() {
        guard.controller = Some(controller.clone());
        guard.tx = Some(tx);
    }
    let _ = app.run_on_main_thread(move || {
        apply_carbon_bindings_on_main(&controller);
    });
}

pub fn refresh_carbon_hotkeys(app: &AppHandle, controller: Arc<HotkeyController>) {
    if let Ok(mut guard) = carbon_state().lock() {
        guard.controller = Some(controller.clone());
    }
    let _ = app.run_on_main_thread(move || {
        apply_carbon_bindings_on_main(&controller);
    });
}

tauri_panel! {
    panel!(ShelfPanel {
        config: {
            can_become_key_window: false,
            is_floating_panel: true
        }
        with: {
            tracking_area: {
                options: TrackingAreaOptions::new()
                    .active_always()
                    .mouse_entered_and_exited()
                    .mouse_moved(),
                auto_resize: true
            }
        }
    })

    panel!(OverlayPanel {
        config: {
            can_become_key_window: true,
            is_floating_panel: true
        }
    })
}

pub fn configure_shelf_window_on_main(_app: &AppHandle, shelf_win: &WebviewWindow) {
    if let Ok(panel) = shelf_win.to_panel::<ShelfPanel>() {
        panel.set_level(PanelLevel::Floating.value());
        panel.set_hides_on_deactivate(false);
        panel.set_has_shadow(false);
        // 关键：非激活悬浮面板默认不接收 mouseMoved，必须显式开启，否则 WKWebView 鼠标划过卡片无摆正与放大动效
        panel.set_accepts_mouse_moved_events(true);
        let _ = panel.add_style_mask(StyleMask::empty().nonactivating_panel().into());
        panel.set_collection_behavior(
            CollectionBehavior::new()
                .can_join_all_spaces()
                .full_screen_auxiliary()
                .into(),
        );
    }
}

pub fn configure_overlay_window_on_main(_app: &AppHandle, overlay_win: &WebviewWindow) {
    if let Ok(panel) = overlay_win.to_panel::<OverlayPanel>() {
        panel.set_level(PanelLevel::ScreenSaver.value());
        panel.set_hides_on_deactivate(false);
        panel.set_has_shadow(false);
        panel.set_accepts_mouse_moved_events(true);
        let _ = panel.add_style_mask(StyleMask::empty().nonactivating_panel().into());
        panel.set_collection_behavior(
            CollectionBehavior::new()
                .can_join_all_spaces()
                .full_screen_auxiliary()
                .into(),
        );
    }
}

pub fn init_panels_and_vibrancy(app: &AppHandle) {
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    // 若存在预置窗口则初始化（默认 0 WebView 启动，窗口在首次使用时动态配置）
    if let Some(shelf_win) = app.get_webview_window("shelf") {
        configure_shelf_window_on_main(app, &shelf_win);
    }

    if let Some(overlay_win) = app.get_webview_window("overlay") {
        configure_overlay_window_on_main(app, &overlay_win);
    }

    // 首次无权限启动时通过官方系统 API 主动向「屏幕录制」与「辅助功能」注册条目
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let _ = handle.run_on_main_thread(|| {
            register_missing_permissions();
        });
    });
}

/// 必须在主线程上下文内同步调用，消除嵌套 run_on_main_thread 导致的显示/事件顺序错位
pub fn show_shelf_panel_sync_on_main(app: &AppHandle) {
    if let Ok(panel) = app.get_webview_panel("shelf") {
        panel.set_accepts_mouse_moved_events(true);
        panel.set_ignores_mouse_events(false);
        panel.order_front_regardless();
    } else if let Some(win) = app.get_webview_window("shelf") {
        let _ = win.set_ignore_cursor_events(false);
        let _ = win.show();
    }
}

/// 所有 AppKit / NSPanel 调用统一派发至主线程执行（修复 H02 后台线程调 ObjC 崩溃风险）
pub fn show_shelf_panel_on_main(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        show_shelf_panel_sync_on_main(&handle);
    });
}

pub fn hide_shelf_panel_on_main(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel("shelf") {
            panel.set_ignores_mouse_events(true);
            panel.hide();
        } else if let Some(win) = handle.get_webview_window("shelf") {
            let _ = win.hide();
        }
    });
}

pub fn destroy_panel_window_on_main(app: &AppHandle, label: &str) {
    let handle = app.clone();
    let label_owned = label.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel(&label_owned) {
            panel.resign_key_window();
            panel.hide();
            if let Some(win) = panel.to_window() {
                let _ = win.destroy();
            }
        } else if let Some(win) = handle.get_webview_window(&label_owned) {
            let _ = win.destroy();
        }
    });
}

pub fn show_overlay_panel_sync_on_main(app: &AppHandle, make_key: bool) {
    if let Ok(panel) = app.get_webview_panel("overlay") {
        if make_key {
            panel.show_and_make_key();
        } else {
            panel.show();
        }
    } else if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.show();
        if make_key {
            let _ = win.set_focus();
        }
    }
}

pub fn show_overlay_panel_on_main(app: &AppHandle, make_key: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        show_overlay_panel_sync_on_main(&handle, make_key);
    });
}

pub fn hide_overlay_panel_on_main(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel("overlay") {
            panel.resign_key_window();
            panel.hide();
        }
        if let Some(win) = handle.get_webview_window("overlay") {
            let _ = win.hide();
            // 隐藏瞬间缩回 1×1，立即释放全屏透明合成显存
            let _ = win.set_size(LogicalSize::new(1.0, 1.0));
        }
    });
}

pub fn set_overlay_ime_focus_on_main(app: &AppHandle, active: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel("overlay") {
            if active {
                panel.show_and_make_key();
            } else {
                panel.resign_key_window();
            }
        }
    });
}

/// 增强热键引擎（CGEventTap）：授权辅助功能后自动拉起（每 2s 自检恢复，永不永久退出），负责抢占远控/微信等冲突键
pub fn spawn_cgevent_tap_listener(
    controller: Arc<HotkeyController>,
    tx: UnboundedSender<HotkeyAction>,
) {
    std::thread::Builder::new()
        .name("filmclasp-macos-cgeventtap".into())
        .spawn(move || {
            let mut warned_once = false;
            while !controller.is_stopped() {
                let ctrl_cb = controller.clone();
                let tx_cb = tx.clone();
                let current_loop = CFRunLoop::get_current();
                let tap = CGEventTap::new(
                    CGEventTapLocation::Session,
                    CGEventTapPlacement::HeadInsertEventTap,
                    CGEventTapOptions::Default,
                    vec![CGEventType::KeyDown],
                    move |_proxy, event_type, event| {
                        match event_type {
                            CGEventType::TapDisabledByTimeout
                            | CGEventType::TapDisabledByUserInput => {
                                warn!("macOS CGEventTap disabled by system; re-enabling");
                                return None;
                            }
                            CGEventType::KeyDown => {
                                if ctrl_cb.is_paused() {
                                    return None;
                                }
                                let keycode = event
                                    .get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE)
                                    as u16;
                                if let Some(key_name) = mac_keycode_to_name(keycode) {
                                    let flags = event.get_flags();
                                    let ctrl = flags.contains(CGEventFlags::CGEventFlagControl);
                                    let alt = flags.contains(CGEventFlags::CGEventFlagAlternate);
                                    let shift = flags.contains(CGEventFlags::CGEventFlagShift);
                                    let meta = flags.contains(CGEventFlags::CGEventFlagCommand);

                                    if let Some(action) =
                                        ctrl_cb.match_shortcut(ctrl, alt, shift, meta, key_name)
                                    {
                                        if ctrl_cb.claim_fire_slot(action) {
                                            let _ = tx_cb.send(action);
                                        }
                                        event.set_type(CGEventType::Null);
                                        return Some(event.to_owned());
                                    }
                                }
                            }
                            _ => {}
                        }
                        None
                    },
                );

                match tap {
                    Ok(tap) => unsafe {
                        let source = tap
                            .mach_port
                            .create_runloop_source(0)
                            .expect("failed to create CGEventTap runloop source");
                        current_loop.add_source(&source, kCFRunLoopCommonModes);
                        tap.enable();
                        CGEVENT_ACTIVE.store(true, Ordering::Release);
                        info!("macOS Session CGEventTap hotkey listener active");
                        while !controller.is_stopped() {
                            CFRunLoop::run_in_mode(
                                kCFRunLoopDefaultMode,
                                Duration::from_millis(500),
                                false,
                            );
                            tap.enable();
                        }
                        current_loop.remove_source(&source, kCFRunLoopCommonModes);
                        CGEVENT_ACTIVE.store(false, Ordering::Release);
                        info!("macOS CGEventTap hotkey listener stopped cleanly");
                    },
                    Err(()) => {
                        CGEVENT_ACTIVE.store(false, Ordering::Release);
                        if !warned_once {
                            warn!(
                                "macOS CGEventTap awaiting Accessibility permission (Carbon RegisterEventHotKey remains active; auto-retrying every 2s)"
                            );
                            warned_once = true;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        })
        .ok();
}

pub fn cursor_position() -> Option<(i32, i32)> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
    let event = CGEvent::new(source).ok()?;
    let pt = event.location();
    Some((pt.x.round() as i32, pt.y.round() as i32))
}

fn cf_dict_get_i64(dict: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<i64> {
    let k = unsafe { CFString::wrap_under_get_rule(key) };
    dict.find(&k)
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|n| n.to_i64())
}

fn cf_dict_get_f64(dict: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<f64> {
    let k = unsafe { CFString::wrap_under_get_rule(key) };
    dict.find(&k)
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|n| n.to_f64())
}

fn cf_bounds_f64(dict: &CFDictionary<CFString, CFType>, key_str: &str) -> Option<f64> {
    let k = CFString::new(key_str);
    dict.find(&k)
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|n| n.to_f64())
}

/// 显式按目标停靠显示器四边精确检查前台顶层应用是否全屏覆盖（修复 H05）：
/// 直接读取 Quartz `kCGWindowLayer == 0` 普通应用层窗口，彻底免疫任意系统语言下的
/// `程序坞/Dock` (layer=20)、菜单栏 (layer=24)、状态指示器与桌面小组件误判全屏导致右侧相架“睡死”。
pub fn is_target_monitor_fullscreen(mx: i32, my: i32, mw: i32, mh: i32) -> bool {
    let Some(win_ids) = create_window_list(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return false;
    };
    let Some(descs) = create_description_from_array(win_ids) else {
        return false;
    };

    let self_pid = std::process::id() as i64;
    let target_right = mx + mw;
    let target_bottom = my + mh;
    let bounds_key = unsafe { CFString::wrap_under_get_rule(kCGWindowBounds) };

    for i in 0..descs.len() {
        let Some(dict) = descs.get(i) else {
            continue;
        };
        // 仅检查标准应用窗口层（layer == 0），自动跳过 Dock/程序坞、Menubar、系统浮层和壁纸
        let layer = cf_dict_get_i64(&dict, unsafe { kCGWindowLayer }).unwrap_or(-1);
        if layer != 0 {
            continue;
        }
        let pid = cf_dict_get_i64(&dict, unsafe { kCGWindowOwnerPID }).unwrap_or(0);
        if pid == self_pid {
            continue;
        }
        let alpha = cf_dict_get_f64(&dict, unsafe { kCGWindowAlpha }).unwrap_or(1.0);
        if alpha <= 0.01 {
            continue;
        }
        let Some(bounds_val) = dict.find(&bounds_key) else {
            continue;
        };
        let Some(bounds_dict) = bounds_val.downcast::<CFDictionary>() else {
            continue;
        };
        let bounds: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(bounds_dict.as_concrete_TypeRef()) };
        let (Some(x), Some(y), Some(w), Some(h)) = (
            cf_bounds_f64(&bounds, "X"),
            cf_bounds_f64(&bounds, "Y"),
            cf_bounds_f64(&bounds, "Width"),
            cf_bounds_f64(&bounds, "Height"),
        ) else {
            continue;
        };
        let (wx, wy, ww, wh) = (
            x.round() as i32,
            y.round() as i32,
            w.round() as i32,
            h.round() as i32,
        );
        if ww < 64 || wh < 64 {
            continue;
        }
        let win_right = wx + ww;
        let win_bottom = wy + wh;

        // 仅检查目标屏幕上最靠前的普通应用窗口
        let intersects =
            wx < target_right && win_right > mx && wy < target_bottom && win_bottom > my;
        if !intersects {
            continue;
        }
        return wx <= mx && wy <= my && win_right >= target_right && win_bottom >= target_bottom;
    }
    false
}

pub fn request_screen_capture_permission() -> bool {
    unsafe { CGRequestScreenCaptureAccess() }
}

pub fn request_accessibility_permission() -> bool {
    unsafe {
        let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let value = CFBoolean::true_value();
        let options = CFDictionary::from_CFType_pairs(&[(key, value)]);
        AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef())
    }
}

pub fn register_missing_permissions() {
    if std::env::var_os("SNAPSHELF_NO_PERMISSION_PROMPT").is_some() {
        return;
    }
    let status = check_permissions();
    if !status.screen_recording {
        let _ = request_screen_capture_permission();
    }
    if !status.accessibility_or_input {
        let _ = request_accessibility_permission();
    }
}

pub fn check_permissions() -> PermissionStatusDto {
    let screen = unsafe { CGPreflightScreenCaptureAccess() };
    let access = unsafe { AXIsProcessTrusted() };
    let carbon_ok = CARBON_ACTIVE.load(Ordering::Acquire);
    let cgevent_ok = CGEVENT_ACTIVE.load(Ordering::Acquire);
    let hotkey_engine = match (carbon_ok, cgevent_ok) {
        (true, true) => "dual",
        (true, false) => "carbon",
        (false, true) => "cgeventtap",
        (false, false) => "inactive",
    };
    PermissionStatusDto {
        platform: "macos".into(),
        screen_recording: screen,
        accessibility_or_input: access,
        hotkey_engine: hotkey_engine.into(),
    }
}

pub fn open_permission_settings(kind: &str) -> Result<(), String> {
    let url = match kind {
        "screen" => {
            let _ = request_screen_capture_permission();
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        _ => {
            let _ = request_accessibility_permission();
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
    };
    Command::new("open")
        .arg(url)
        .spawn()
        .map_err(|e| format!("failed to open macOS system settings: {e}"))?;
    Ok(())
}

fn mac_keycode_to_name(code: u16) -> Option<&'static str> {
    match code {
        0 => Some("A"),
        1 => Some("S"),
        2 => Some("D"),
        3 => Some("F"),
        4 => Some("H"),
        5 => Some("G"),
        6 => Some("Z"),
        7 => Some("X"),
        8 => Some("C"),
        9 => Some("V"),
        11 => Some("B"),
        12 => Some("Q"),
        13 => Some("W"),
        14 => Some("E"),
        15 => Some("R"),
        16 => Some("Y"),
        17 => Some("T"),
        18 => Some("1"),
        19 => Some("2"),
        20 => Some("3"),
        21 => Some("4"),
        22 => Some("6"),
        23 => Some("5"),
        25 => Some("9"),
        26 => Some("7"),
        28 => Some("8"),
        29 => Some("0"),
        31 => Some("O"),
        32 => Some("U"),
        34 => Some("I"),
        35 => Some("P"),
        37 => Some("L"),
        38 => Some("J"),
        40 => Some("K"),
        45 => Some("N"),
        46 => Some("M"),
        49 => Some("SPACE"),
        50 => Some("`"),
        122 => Some("F1"),
        120 => Some("F2"),
        99 => Some("F3"),
        118 => Some("F4"),
        96 => Some("F5"),
        97 => Some("F6"),
        98 => Some("F7"),
        100 => Some("F8"),
        101 => Some("F9"),
        109 => Some("F10"),
        103 => Some("F11"),
        111 => Some("F12"),
        _ => None,
    }
}

fn mac_name_to_keycode(name: &str) -> Option<u32> {
    for code in 0u16..=127 {
        if mac_keycode_to_name(code) == Some(name) {
            return Some(code as u32);
        }
    }
    None
}
