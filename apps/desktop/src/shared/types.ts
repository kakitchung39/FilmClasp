export type RemoteImageStatus = "uploading" | "ready";

export type SyncState =
  | "local_only"
  | "pending_thumb"
  | "thumb_accepted"
  | "downloading_image"
  | "synced"
  | "pending_delete";

export interface ShelfItem {
  id: string;
  created_at: number;
  width: number;
  height: number;
  device_id: string;
  remote_status: RemoteImageStatus;
  image_ready: boolean;
  sync_state: SyncState;
  thumb_path: string;
  image_path: string | null;
}

export interface WindowRect {
  id: number;
  title: string;
  app_name: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface CaptureSessionMeta {
  session_id: string;
  monitor_id: number;
  pixel_width: number;
  pixel_height: number;
  scale_factor: number;
  windows: WindowRect[];
  capture_ms: number;
}

export interface MonitorInfo {
  id: number;
  name: string;
  width: number;
  height: number;
  scale_factor: number;
  is_primary: boolean;
}

export interface PermissionStatus {
  platform: "macos" | "windows" | "other";
  screen_recording: boolean;
  accessibility_or_input: boolean;
  hotkey_engine: "dual" | "carbon" | "cgeventtap" | "win32" | "inactive";
}

export interface ServerProbeResult {
  reachable: boolean;
  latency_ms: number;
  tls_trusted_by_system: boolean;
  cert_fingerprint: string | null;
  message: string;
}

export interface SyncStatus {
  connected: boolean;
  configured: boolean;
  server_url: string;
  last_error: string | null;
  pending_count: number;
}

export interface AppSettings {
  capture_shortcut: string;
  shelf_shortcut: string;
  shelf_limit: number;
  dock_monitor_id: number | null;
  autostart: boolean;
  server_url: string;
  cert_fingerprint: string;
  device_id: string;
  device_name: string;
}

export interface SettingsPatch {
  capture_shortcut?: string;
  shelf_shortcut?: string;
  shelf_limit?: number;
  dock_monitor_id?: number;
  clear_dock_monitor?: boolean;
  autostart?: boolean;
  server_url?: string;
  cert_fingerprint?: string;
}
