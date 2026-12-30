import React, { useEffect, useState } from "react";
import ReactDOM from "react-dom/client";
import "../styles/globals.css";
import { ShelfApp } from "../shelf/ShelfApp";
import { SettingsApp } from "../settings/SettingsApp";
import { OverlayApp } from "../overlay/OverlayApp";

type PreviewView = "desktop" | "overlay";
type ThemeMode = "dark" | "light";

const PreviewStage: React.FC = () => {
  const params = new URLSearchParams(window.location.search);
  const initialView = (params.get("view") === "overlay" ? "overlay" : "desktop") as PreviewView;
  const initialTheme = (params.get("theme") === "light" ? "light" : "dark") as ThemeMode;

  const [view, setView] = useState<PreviewView>(initialView);
  const [theme, setTheme] = useState<ThemeMode>(initialTheme);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  if (view === "overlay") {
    return (
      <div className="relative h-screen w-screen overflow-hidden">
        <OverlayApp />
        <ControlStrip view={view} theme={theme} onView={setView} onTheme={setTheme} />
      </div>
    );
  }

  return (
    <div
      style={{
        background:
          theme === "dark"
            ? "radial-gradient(circle at 22% 24%, #29354d 0%, #171d2d 48%, #0d1018 100%)"
            : "radial-gradient(circle at 22% 24%, #e5ecf7 0%, #d3e0f2 48%, #c0d2eb 100%)",
      }}
      className="relative flex h-screen w-screen items-center justify-center overflow-hidden"
    >
      {/* 模拟 macOS 顶部菜单栏极简图标位（体现从托盘呼出小窗的真实位置感） */}
      <div
        style={{
          backgroundColor: theme === "dark" ? "rgba(15,17,22,0.55)" : "rgba(255,255,255,0.58)",
          borderColor: "var(--ss-hairline)",
          color: "var(--ss-ink)",
        }}
        className="fixed inset-x-0 top-0 z-10 flex h-7 items-center justify-between border-b px-4 text-[11px] backdrop-blur-xl"
      >
        <span className="font-semibold opacity-75">Finder · File · Edit · View</span>
        <span className="ss-mono flex items-center gap-3 opacity-80">
          <span
            style={{ backgroundColor: "var(--ss-accent-soft)", color: "var(--ss-accent)" }}
            className="rounded px-1.5 py-0.5 font-semibold"
          >
            SnapShelf
          </span>
          <span>17:20</span>
        </span>
      </div>

      {/* 模拟 Mos 风格 340x360 迷你偏好设置小窗（靠左上方展示，不挡右侧放大浮层） */}
      <div
        style={{
          width: 340,
          height: 360,
          borderColor: "var(--ss-hairline-strong)",
          boxShadow: "var(--ss-shadow-float)",
        }}
        className="relative -translate-x-48 overflow-hidden rounded-2xl border"
      >
        <SettingsApp />
      </div>

      {/* 右侧全透明 460px 暗房晾晒绳相架（右 156px 挂菲林照片，左 280px 划过弹出高清放大） */}
      <div className="fixed bottom-4 right-0 top-9 w-[460px]">
        <ShelfApp />
      </div>

      <ControlStrip view={view} theme={theme} onView={setView} onTheme={setTheme} />
    </div>
  );
};

const ControlStrip: React.FC<{
  view: PreviewView;
  theme: ThemeMode;
  onView: (v: PreviewView) => void;
  onTheme: (t: ThemeMode) => void;
}> = ({ view, theme, onView, onTheme }) => (
  <div
    style={{
      backgroundColor: "var(--ss-surface-elevated)",
      borderColor: "var(--ss-hairline-strong)",
      color: "var(--ss-ink)",
      boxShadow: "var(--ss-shadow-float)",
    }}
    className="fixed bottom-4 left-4 z-50 flex items-center gap-2 rounded-xl border px-2.5 py-1.5 text-xs backdrop-blur-xl"
  >
    <button
      type="button"
      onClick={() => onView(view === "desktop" ? "overlay" : "desktop")}
      className="cursor-pointer rounded-md px-2 py-1 font-medium hover:bg-[var(--ss-surface-hover)]"
    >
      切换视图：{view === "desktop" ? "晾晒绳 + Mos小窗" : "截屏取景器"}
    </button>
    <span style={{ backgroundColor: "var(--ss-hairline-strong)" }} className="h-3.5 w-px" />
    <button
      type="button"
      onClick={() => onTheme(theme === "dark" ? "light" : "dark")}
      className="cursor-pointer rounded-md px-2 py-1 font-medium hover:bg-[var(--ss-surface-hover)]"
    >
      主题：{theme === "dark" ? "深色" : "浅色"}
    </button>
  </div>
);

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <PreviewStage />
  </React.StrictMode>,
);
