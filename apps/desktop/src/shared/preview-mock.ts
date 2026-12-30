/**
 * 浏览器实景设计预览用的无副作用模拟数据层。
 * 仅在非 Tauri 浏览器环境（如本地 Vite UI 评审与浏览器可视化核验）自动启用；
 * 在真实 Tauri 桌面运行时绝不触发，所有请求 100% 走原生 Rust IPC。
 */
import type {
  AppSettings,
  CaptureSessionMeta,
  MonitorInfo,
  PermissionStatus,
  ShelfItem,
  SyncStatus,
} from "./types";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 动态绘制高逼真模拟截图数据 URL（涵盖宽屏代码、竖屏移动端、横条聊天与报错日志） */
function makeMockScreenshotDataUrl(
  variant: "code" | "chart" | "mobile" | "toast",
  width: number,
  height: number,
): string {
  if (typeof document === "undefined") return "";
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d");
  if (!ctx) return "";

  if (variant === "code") {
    ctx.fillStyle = "#11141d";
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = "#191e2b";
    ctx.fillRect(0, 0, width, 34);
    ["#ff5f56", "#ffbd2e", "#27c93f"].forEach((c, i) => {
      ctx.fillStyle = c;
      ctx.beginPath();
      ctx.arc(20 + i * 18, 17, 5, 0, Math.PI * 2);
      ctx.fill();
    });
    ctx.fillStyle = "#8b95ad";
    ctx.font = "13px monospace";
    ctx.fillText("sync.rs — snapshelf-desktop", 84, 21);
    const lines = [
      ["#7dd3fc", "pub async fn advance_item_upload(item_id: &str) -> Result<()> {"],
      ["#cbd5e1", "    if item.sync_state == SyncState::PendingThumb {"],
      ["#34d399", "        upload_stage1_thumb(item_id).await?; // <= 1s sync"],
      ["#cbd5e1", "    }"],
      ["#fbbf24", "    if item.local_file_state == LocalFileState::Ready {"],
      ["#a78bfa", "        upload_stage2_lossless_png(item_id).await?;"],
      ["#cbd5e1", "    }"],
      ["#7dd3fc", "}"],
    ];
    lines.forEach(([color, text], idx) => {
      ctx.fillStyle = "#475569";
      ctx.fillText(String(idx + 41), 16, 68 + idx * 28);
      ctx.fillStyle = color;
      ctx.fillText(text, 48, 68 + idx * 28);
    });
    // 模拟已标红框
    ctx.strokeStyle = "#ef4444";
    ctx.lineWidth = 3;
    ctx.strokeRect(42, 102, 470, 32);
  } else if (variant === "chart") {
    ctx.fillStyle = "#f8fafc";
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = "#0f172a";
    ctx.font = "600 18px sans-serif";
    ctx.fillText("Q4 延迟实测分布 (ms)", 24, 38);
    ctx.fillStyle = "#64748b";
    ctx.font = "12px sans-serif";
    ctx.fillText("macOS 14 Apple Silicon · Windows 11 x64", 24, 60);
    const bars = [
      { label: "抓屏定格", v: 64, c: "#0a66e8" },
      { label: "窗口吸附", v: 18, c: "#059669" },
      { label: "本地入架", v: 112, c: "#2563eb" },
      { label: "双端缩略图", v: 420, c: "#d97706" },
    ];
    bars.forEach((b, i) => {
      const y = 96 + i * 54;
      ctx.fillStyle = "#334155";
      ctx.font = "13px sans-serif";
      ctx.fillText(b.label, 24, y + 18);
      ctx.fillStyle = "#e2e8f0";
      ctx.fillRect(110, y, width - 170, 24);
      ctx.fillStyle = b.c;
      ctx.fillRect(110, y, ((width - 170) * b.v) / 500, 24);
      ctx.fillStyle = "#0f172a";
      ctx.font = "600 12px monospace";
      ctx.fillText(`${b.v}ms`, width - 52, y + 17);
    });
  } else if (variant === "mobile") {
    ctx.fillStyle = "#18181b";
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = "#27272a";
    ctx.fillRect(16, 20, width - 32, 48);
    ctx.fillStyle = "#f4f4f5";
    ctx.font = "600 16px sans-serif";
    ctx.fillText("部署确认 · 腾讯云广州", 30, 50);
    for (let i = 0; i < 4; i++) {
      ctx.fillStyle = i % 2 === 0 ? "#1e293b" : "#0f3d2e";
      ctx.fillRect(20, 92 + i * 74, width - 40, 58);
      ctx.fillStyle = "#e2e8f0";
      ctx.font = "13px sans-serif";
      ctx.fillText(
        ["HTTPS 自签名指纹已校验", "WSS 通道延迟 28ms", "Win 11 客户端已在线", "最近 8 张队列已对齐"][i],
        34,
        126 + i * 74,
      );
    }
  } else {
    ctx.fillStyle = "#fef2f2";
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = "#b91c1c";
    ctx.font = "600 15px monospace";
    ctx.fillText("ERR_CONNECTION_REFUSED  127.0.0.1:8443  (retrying in 2s...)", 20, height / 2 + 5);
  }

  return canvas.toDataURL("image/png");
}

let cachedItems: ShelfItem[] | null = null;

export function getMockShelfItems(): ShelfItem[] {
  if (cachedItems) return cachedItems;
  const now = Date.now();
  const codeUrl = makeMockScreenshotDataUrl("code", 640, 320);
  const chartUrl = makeMockScreenshotDataUrl("chart", 640, 360);
  const mobileUrl = makeMockScreenshotDataUrl("mobile", 320, 440);
  const toastUrl = makeMockScreenshotDataUrl("toast", 640, 120);

  cachedItems = [
    {
      id: "0194b1a0-0001-7000-8000-000000000001",
      created_at: now - 12_000,
      width: 1440,
      height: 720,
      device_id: "win11-workstation",
      remote_status: "ready",
      image_ready: true,
      sync_state: "synced",
      thumb_path: codeUrl,
      image_path: codeUrl,
    },
    {
      id: "0194b1a0-0002-7000-8000-000000000002",
      created_at: now - 140_000,
      width: 1280,
      height: 720,
      device_id: "mac-arm64",
      remote_status: "uploading",
      image_ready: false,
      sync_state: "downloading_image",
      thumb_path: chartUrl,
      image_path: null,
    },
    {
      id: "0194b1a0-0003-7000-8000-000000000003",
      created_at: now - 620_000,
      width: 640,
      height: 880,
      device_id: "mac-arm64",
      remote_status: "ready",
      image_ready: true,
      sync_state: "synced",
      thumb_path: mobileUrl,
      image_path: mobileUrl,
    },
    {
      id: "0194b1a0-0004-7000-8000-000000000004",
      created_at: now - 2_400_000,
      width: 1120,
      height: 210,
      device_id: "win11-workstation",
      remote_status: "ready",
      image_ready: true,
      sync_state: "synced",
      thumb_path: toastUrl,
      image_path: toastUrl,
    },
  ];
  return cachedItems;
}

export const MOCK_SETTINGS: AppSettings = {
  capture_shortcut: "Alt+Shift+X",
  shelf_shortcut: "Alt+Shift+S",
  shelf_limit: 8,
  dock_monitor_id: 1,
  autostart: true,
  server_url: "https://sync.example.com/fc-demo",
  cert_fingerprint: "",
  device_id: "mac-arm64-01",
  device_name: "FilmClasp-macOS",
};

export const MOCK_MONITORS: MonitorInfo[] = [
  { id: 1, name: "Studio Display", width: 2560, height: 1440, scale_factor: 2, is_primary: true },
  { id: 2, name: "Dell U2723QE (右侧副屏)", width: 1920, height: 1080, scale_factor: 1.5, is_primary: false },
];

export const MOCK_PERMISSIONS: PermissionStatus = {
  platform: "macos",
  screen_recording: true,
  accessibility_or_input: true,
  hotkey_engine: "dual",
};

export const MOCK_SYNC_STATUS: SyncStatus = {
  connected: true,
  configured: true,
  server_url: "https://sync.example.com/fc-demo",
  last_error: null,
  pending_count: 0,
};

/** 为浏览器预览构造一张模拟桌面底图 RGBA 帧缓冲与顶级窗口矩形 */
export function buildMockCaptureFrame(width: number, height: number): {
  meta: CaptureSessionMeta;
  rgba: ArrayBuffer;
} {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d")!;

  // 柔和桌面壁纸渐变
  const grad = ctx.createLinearGradient(0, 0, width, height);
  grad.addColorStop(0, "#1d2438");
  grad.addColorStop(0.5, "#172033");
  grad.addColorStop(1, "#0f172a");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, width, height);

  // 模拟窗口 1：编辑器窗口
  const w1 = { x: Math.round(width * 0.08), y: Math.round(height * 0.12), w: Math.round(width * 0.52), h: Math.round(height * 0.68) };
  ctx.fillStyle = "#131722";
  ctx.fillRect(w1.x, w1.y, w1.w, w1.h);
  ctx.fillStyle = "#1c2233";
  ctx.fillRect(w1.x, w1.y, w1.w, 36);
  ctx.fillStyle = "#94a3b8";
  ctx.font = "13px monospace";
  ctx.fillText("OverlayApp.tsx — FilmClasp", w1.x + 16, w1.y + 23);
  for (let i = 0; i < 12; i++) {
    ctx.fillStyle = i % 3 === 0 ? "#60a5fa" : i % 3 === 1 ? "#cbd5e1" : "#34d399";
    ctx.fillRect(w1.x + 28 + (i % 3) * 18, w1.y + 62 + i * 26, Math.round(w1.w * (0.35 + ((i * 19) % 45) / 100)), 10);
  }

  // 模拟窗口 2：浅色文档窗口（测试暗色/浅色混合背景下的标注与放大镜）
  const w2 = { x: Math.round(width * 0.46), y: Math.round(height * 0.22), w: Math.round(width * 0.42), h: Math.round(height * 0.58) };
  ctx.fillStyle = "#f8fafc";
  ctx.fillRect(w2.x, w2.y, w2.w, w2.h);
  ctx.fillStyle = "#e2e8f0";
  ctx.fillRect(w2.x, w2.y, w2.w, 36);
  ctx.fillStyle = "#0f172a";
  ctx.font = "600 16px sans-serif";
  ctx.fillText("FilmClasp 影夹 · 双端联调清单", w2.x + 24, w2.y + 72);
  ctx.fillStyle = "#475569";
  ctx.font = "13px sans-serif";
  ["• 快捷键响应 ≤ 150 ms", "• 确认入架 ≤ 200 ms", "• 腾讯云缩略图同步 ≤ 1 s", "• 远控切回热键自动自愈"].forEach(
    (line, idx) => {
      ctx.fillText(line, w2.x + 24, w2.y + 112 + idx * 32);
    },
  );

  const imgData = ctx.getImageData(0, 0, width, height);
  return {
    meta: {
      session_id: "preview-session",
      monitor_id: 1,
      pixel_width: width,
      pixel_height: height,
      scale_factor: 1,
      capture_ms: 42,
      windows: [
        { id: 2, title: "双端联调清单", app_name: "Notes", x: w2.x, y: w2.y, width: w2.w, height: w2.h },
        { id: 1, title: "OverlayApp.tsx", app_name: "Code", x: w1.x, y: w1.y, width: w1.w, height: w1.h },
      ],
    },
    rgba: imgData.data.buffer,
  };
}
