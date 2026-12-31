import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  getMockShelfItems,
  isTauriRuntime,
  MOCK_MONITORS,
  MOCK_PERMISSIONS,
  MOCK_SETTINGS,
  MOCK_SYNC_STATUS,
} from "./preview-mock";
import type {
  AppSettings,
  CaptureSessionMeta,
  MonitorInfo,
  PermissionStatus,
  ServerProbeResult,
  SettingsPatch,
  ShelfItem,
  SyncStatus,
} from "./types";

export const EVENTS = {
  CAPTURE_READY: "snapshelf://capture-ready",
  SHELF_ITEMS_UPDATED: "snapshelf://shelf-items-updated",
  SHELF_VISIBILITY_CHANGED: "snapshelf://shelf-visibility",
  SHELF_PEEK: "snapshelf://shelf-peek",
  SHELF_POINTER: "snapshelf://shelf-pointer",
  SYNC_STATUS_CHANGED: "snapshelf://sync-status",
  HOTKEY_CONFLICT: "snapshelf://hotkey-conflict",
  PERMISSION_REQUIRED: "snapshelf://permission-required",
  SETTINGS_SWITCH_TAB: "snapshelf://settings-switch-tab",
} as const;

export function toAssetUrl(filePath: string): string {
  if (!filePath) return "";
  if (filePath.startsWith("data:") || filePath.startsWith("http://") || filePath.startsWith("https://")) {
    return filePath;
  }
  return convertFileSrc(filePath);
}

export async function triggerCapture(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("trigger_capture");
}

export async function getPendingCaptureMeta(): Promise<CaptureSessionMeta | null> {
  if (!isTauriRuntime()) return null;
  return await invoke<CaptureSessionMeta | null>("get_pending_capture_meta");
}

export async function notifyOverlayFrameReady(sessionId: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("overlay_frame_ready", { sessionId });
}

export async function fetchCapturePixels(sessionId: string): Promise<ArrayBuffer> {
  return await invoke<ArrayBuffer>("get_capture_pixels", { sessionId });
}

export async function commitCapture(params: {
  sessionId: string;
  width: number;
  height: number;
  rgbaBytes: Uint8Array;
}): Promise<ShelfItem> {
  if (!isTauriRuntime()) {
    return getMockShelfItems()[0];
  }
  return await invoke<ShelfItem>("commit_capture", params.rgbaBytes, {
    headers: {
      "x-session-id": params.sessionId,
      "x-width": String(params.width),
      "x-height": String(params.height),
    },
  });
}

export async function cancelCapture(sessionId: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("cancel_capture", { sessionId });
}

export async function setOverlayImeFocus(active: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_overlay_ime_focus", { active });
}

export async function notifyShelfReady(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return await invoke<boolean>("notify_shelf_ready");
}

export async function listShelfItems(): Promise<ShelfItem[]> {
  if (!isTauriRuntime()) return getMockShelfItems();
  return await invoke<ShelfItem[]>("list_shelf_items");
}

export async function copyShelfItem(id: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("copy_shelf_item", { id });
}

export async function deleteShelfItem(id: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("delete_shelf_item", { id });
}

export async function setShelfDragLock(locked: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_shelf_drag_lock", { locked });
}

export async function setShelfHovered(hovered: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_shelf_hovered", { hovered });
}

export async function setShelfMagnifyActive(active: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_shelf_magnify_active", { active });
}

export async function prepareDragIcon(id: string): Promise<string> {
  if (!isTauriRuntime()) return "";
  return await invoke<string>("prepare_drag_icon", { id });
}

export async function collapseShelfNow(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("collapse_shelf_now");
}

export async function openSettingsWindow(tab: "general" | "sync" = "general"): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("open_settings_window", { tab });
}

export async function getSettings(): Promise<AppSettings> {
  if (!isTauriRuntime()) return { ...MOCK_SETTINGS };
  return await invoke<AppSettings>("get_settings");
}

export async function updateSettings(patch: SettingsPatch): Promise<AppSettings> {
  if (!isTauriRuntime()) {
    return {
      ...MOCK_SETTINGS,
      ...patch,
      dock_monitor_id: patch.clear_dock_monitor
        ? null
        : patch.dock_monitor_id ?? MOCK_SETTINGS.dock_monitor_id,
    };
  }
  return await invoke<AppSettings>("update_settings", { patch });
}

export async function listMonitors(): Promise<MonitorInfo[]> {
  if (!isTauriRuntime()) return MOCK_MONITORS;
  return await invoke<MonitorInfo[]>("list_monitors");
}

export async function checkPermissions(): Promise<PermissionStatus> {
  if (!isTauriRuntime()) return MOCK_PERMISSIONS;
  return await invoke<PermissionStatus>("check_permissions");
}

export async function openSystemPermissionSettings(kind: "screen" | "accessibility"): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("open_permission_settings", { kind });
}

export async function setHotkeyCapturePaused(paused: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_hotkey_capture_paused", { paused });
}

export async function restartHotkeyListener(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("restart_hotkey_listener");
}

export async function relaunchApp(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("relaunch_app");
}

export async function probeSyncServer(serverUrl: string): Promise<ServerProbeResult> {
  if (!isTauriRuntime()) {
    return {
      reachable: true,
      latency_ms: 28,
      tls_trusted_by_system: false,
      cert_fingerprint: "8F:2C:91:4A:E7:03:5B:12:4D:9A:6F:10:C3:8E:77:51:A2:10:4E:99:7C:8B:01:3F:6D:44:22:18:90:AA:BC:DE",
      message: "检测到自签证书服务端（28ms），可一键信任并填入指纹",
    };
  }
  return await invoke<ServerProbeResult>("probe_sync_server", { serverUrl });
}

export async function forceSyncNow(): Promise<SyncStatus> {
  if (!isTauriRuntime()) return MOCK_SYNC_STATUS;
  return await invoke<SyncStatus>("force_sync_now");
}

export async function connectSyncServer(params: {
  serverUrl: string;
  certFingerprint: string;
}): Promise<SyncStatus> {
  if (!isTauriRuntime()) {
    return {
      ...MOCK_SYNC_STATUS,
      configured: true,
      connected: true,
      server_url: params.serverUrl,
    };
  }
  return await invoke<SyncStatus>("connect_sync_server", params);
}

export async function disconnectSyncServer(): Promise<SyncStatus> {
  if (!isTauriRuntime()) {
    return {
      connected: false,
      configured: false,
      server_url: "",
      last_error: null,
      pending_count: 0,
    };
  }
  return await invoke<SyncStatus>("disconnect_sync_server");
}

export async function getSyncStatus(): Promise<SyncStatus> {
  if (!isTauriRuntime()) return MOCK_SYNC_STATUS;
  return await invoke<SyncStatus>("get_sync_status");
}

export function onCaptureReady(cb: (meta: CaptureSessionMeta) => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<CaptureSessionMeta>(EVENTS.CAPTURE_READY, (e) => cb(e.payload));
}

export function onShelfItemsUpdated(cb: (items: ShelfItem[]) => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<ShelfItem[]>(EVENTS.SHELF_ITEMS_UPDATED, (e) => cb(e.payload));
}

export function onShelfVisibilityChanged(cb: (visible: boolean) => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<boolean>(EVENTS.SHELF_VISIBILITY_CHANGED, (e) => cb(e.payload));
}

export function onShelfPeek(cb: () => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen(EVENTS.SHELF_PEEK, () => cb());
}

export function onShelfPointer(
  cb: (pt: { x: number; y: number; inside: boolean }) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<{ x: number; y: number; inside: boolean }>(EVENTS.SHELF_POINTER, (e) =>
    cb(e.payload),
  );
}

export function onSyncStatusChanged(cb: (status: SyncStatus) => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<SyncStatus>(EVENTS.SYNC_STATUS_CHANGED, (e) => cb(e.payload));
}

export function onPermissionRequired(cb: (kind: string) => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<string>(EVENTS.PERMISSION_REQUIRED, (e) => cb(e.payload));
}

export function onSettingsSwitchTab(cb: (tab: "general" | "sync") => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return Promise.resolve(() => {});
  return listen<string>(EVENTS.SETTINGS_SWITCH_TAB, (e) => {
    cb(e.payload === "sync" ? "sync" : "general");
  });
}
