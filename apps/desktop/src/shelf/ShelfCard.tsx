import React, { useRef, useState } from "react";
import { Check, CloudDownload, GripVertical, X } from "lucide-react";
import { startDrag } from "@crabnebula/tauri-plugin-drag";
import {
  copyShelfItem,
  prepareDragIcon,
  setShelfDragLock,
  toAssetUrl,
} from "../shared/tauri-bridge";
import { isTauriRuntime } from "../shared/preview-mock";
import type { ShelfItem } from "../shared/types";

interface ShelfCardProps {
  item: ShelfItem;
  index: number;
  isHovered: boolean;
  onHoverChange: (item: ShelfItem | null, anchorY: number) => void;
  onRequestDelete: (item: ShelfItem) => void;
}

const NATURAL_TILTS = [-1.7, 1.4, -1.1, 1.6, -1.4, 1.2, -1.5, 1.0, -1.3, 1.5];
const DRAG_THRESHOLD_PX = 5;

function formatRelativeTime(tsMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
  if (diffSec < 15) return "刚刚";
  if (diffSec < 60) return `${diffSec}s`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m`;
  const diffHour = Math.floor(diffMin / 60);
  if (diffHour < 24) return `${diffHour}h`;
  return `${Math.floor(diffHour / 24)}d`;
}

let globalDragSession = 0;

/**
 * 原生跨应用文件拖出核心函数：
 * 绕过 WKWebView 在非激活 NSPanel 下不可靠的 HTML5 draggable，
 * 通过鼠标按下位移 > 5px 直接唤起 macOS NSDraggingSession / Windows DoDragDrop，
 * 并先用 Rust 准备好紧凑 PNG 拖拽缩略图（避免 NSImage 读 WebP 失败或按 4K 放大）。
 */
export async function triggerNativeItemDrag(
  item: ShelfItem,
  callbacks: {
    onBlocked?: () => void;
    onStart?: () => void;
    onEnd?: () => void;
  } = {},
): Promise<void> {
  if (!item.image_ready || !item.image_path) {
    callbacks.onBlocked?.();
    return;
  }
  if (!isTauriRuntime()) return;

  const session = ++globalDragSession;
  let released = false;
  const releaseLock = () => {
    if (released || globalDragSession !== session) return;
    released = true;
    window.clearTimeout(fallbackTimer);
    callbacks.onEnd?.();
    void setShelfDragLock(false);
  };

  const fallbackTimer = window.setTimeout(releaseLock, 18000);
  callbacks.onStart?.();
  await setShelfDragLock(true);

  try {
    let iconPath = item.image_path;
    try {
      const prepared = await prepareDragIcon(item.id);
      if (prepared) iconPath = prepared;
    } catch {
      // 回退原图 PNG，绝不传 WebP 给 NSImage
    }

    await startDrag(
      {
        item: [item.image_path],
        icon: iconPath,
      },
      (payload) => {
        if (payload.result === "Dropped" || payload.result === "Cancelled") {
          releaseLock();
        }
      },
    );
  } catch (err) {
    console.error("Native file drag failed:", err);
    releaseLock();
  }
}

/** 精工拉丝钛金属暗房弹簧夹（与 FilmClasp 影夹主图标呼应） */
const MetalClip: React.FC<{ active: boolean }> = ({ active }) => (
  <svg
    width="20"
    height="24"
    viewBox="0 0 20 24"
    fill="none"
    aria-hidden="true"
    className="pointer-events-none relative z-20 -mb-2.5 drop-shadow-[0_2px_4px_rgba(0,0,0,0.42)]"
  >
    {/* 上方穿过细绳的金属挂环 */}
    <rect
      x="7.2"
      y="1"
      width="5.6"
      height="6.2"
      rx="2.8"
      stroke={active ? "var(--ss-accent)" : "var(--ss-clip-highlight)"}
      strokeWidth="1.6"
    />
    {/* 金属夹主体 */}
    <path
      d="M5.5 6.4C5.5 5.63 6.13 5 6.9 5H13.1C13.87 5 14.5 5.63 14.5 6.4L15.6 20.4C15.68 21.33 14.95 22.1 14.02 22.1H5.98C5.05 22.1 4.32 21.33 4.4 20.4L5.5 6.4Z"
      fill={active ? "var(--ss-accent)" : "var(--ss-clip-metal)"}
    />
    {/* 顶端防滑横纹 */}
    <rect x="7.4" y="6.8" width="5.2" height="1" rx="0.5" fill="rgba(255,255,255,0.45)" />
    <rect x="7.4" y="8.6" width="5.2" height="1" rx="0.5" fill="rgba(255,255,255,0.3)" />
    {/* 居中弹簧视窗 + 钢丝卷 */}
    <rect x="7.5" y="11" width="5" height="4.8" rx="1.2" fill="var(--ss-clip-dark)" />
    <path
      d="M8.3 12.2H11.7M8.3 13.4H11.7M8.3 14.6H11.7"
      stroke="rgba(255,255,255,0.65)"
      strokeWidth="0.9"
      strokeLinecap="round"
    />
    {/* 底部夹口高光 */}
    <rect x="6" y="19.6" width="8" height="1.2" rx="0.6" fill="rgba(255,255,255,0.38)" />
  </svg>
);

/**
 * 夹在暗房晾晒绳上的统一 4:3 菲林相片：
 * - 鼠标划过即物理摆正并在左侧弹出高清完整比例预览；
 * - 按下不动松手（< 5px）：复制无损原图到剪贴板；
 * - 按住拖动（> 5px）：即刻触发系统原生拖拽，直接拉进微信、浏览器、Finder、Notion 等任意应用。
 */
export const ShelfCard: React.FC<ShelfCardProps> = ({
  item,
  index,
  isHovered,
  onHoverChange,
  onRequestDelete,
}) => {
  const [copied, setCopied] = useState(false);
  const [copying, setCopying] = useState(false);
  const [dragBlockedHint, setDragBlockedHint] = useState(false);
  const [dragging, setDragging] = useState(false);
  const cardRef = useRef<HTMLDivElement | null>(null);

  const canDragOut = item.image_ready && Boolean(item.image_path);
  const tilt = NATURAL_TILTS[index % NATURAL_TILTS.length];
  const frameNumber = String(index + 1).padStart(2, "0");

  const handleCopy = async () => {
    if (copying) return;
    setCopying(true);
    try {
      await copyShelfItem(item.id);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1100);
    } catch (err) {
      console.error("Failed to copy screenshot:", err);
    } finally {
      setCopying(false);
    }
  };

  const handleMouseEnter = () => {
    const rect = cardRef.current?.getBoundingClientRect();
    const centerY = rect ? rect.top + rect.height / 2 : 240;
    onHoverChange(item, centerY);
  };

  const handleMouseMove = () => {
    if (!isHovered) {
      handleMouseEnter();
    }
  };

  const handleMouseDown = (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    // 忽略删除按钮点击
    if ((e.target as HTMLElement).closest("button[data-delete='true']")) return;
    e.preventDefault();
    e.stopPropagation();

    const startX = e.clientX;
    const startY = e.clientY;
    let dragged = false;

    const cleanup = () => {
      window.removeEventListener("mousemove", onMove, true);
      window.removeEventListener("mouseup", onUp, true);
    };

    const onMove = (me: MouseEvent) => {
      if (dragged) return;
      const dist = Math.hypot(me.clientX - startX, me.clientY - startY);
      if (dist >= DRAG_THRESHOLD_PX) {
        dragged = true;
        cleanup();
        void triggerNativeItemDrag(item, {
          onBlocked: () => {
            setDragBlockedHint(true);
            window.setTimeout(() => setDragBlockedHint(false), 1400);
          },
          onStart: () => setDragging(true),
          onEnd: () => setDragging(false),
        });
      }
    };

    const onUp = () => {
      cleanup();
      if (!dragged) {
        void handleCopy();
      }
    };

    window.addEventListener("mousemove", onMove, true);
    window.addEventListener("mouseup", onUp, true);
  };

  return (
    <div
      ref={cardRef}
      data-shelf-card-id={item.id}
      onMouseEnter={handleMouseEnter}
      onMouseMove={handleMouseMove}
      className="relative flex flex-col items-center py-0.5"
    >
      <MetalClip active={isHovered || dragging} />

      <div
        role="button"
        tabIndex={0}
        aria-label={`底片 ${frameNumber}，${item.width}×${item.height}，点击复制或按住拖出`}
        onMouseDown={handleMouseDown}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            void handleCopy();
          }
        }}
        style={
          {
            "--film-tilt": `${tilt}deg`,
            backgroundColor: "var(--ss-paper)",
            borderColor: isHovered || dragging ? "var(--ss-accent)" : "var(--ss-paper-edge)",
            boxShadow: isHovered || dragging ? "var(--ss-photo-shadow-hover)" : "var(--ss-photo-shadow)",
            transform: dragging
              ? "translate3d(-10px, -2px, 0) rotate(0deg) scale(0.95)"
              : isHovered
                ? "translate3d(-6px, 0, 0) rotate(0deg) scale(1.06)"
                : `rotate(${tilt}deg) scale(1)`,
          } as React.CSSProperties
        }
        className={`film-print animate-film-in group relative w-[126px] rounded-[6px] border p-[5px] pb-[6px] ${
          dragging ? "cursor-grabbing opacity-85" : "cursor-grab"
        }`}
      >
        <div className="relative aspect-[4/3] w-full overflow-hidden rounded-[2.5px] bg-[#101012]">
          <img
            src={toAssetUrl(item.thumb_path)}
            alt={`Film ${frameNumber}`}
            draggable={false}
            className="pointer-events-none h-full w-full select-none object-cover object-center"
          />

          {/* 悬停轻示可拖动手柄（同步受 isHovered 驱动，确保 macOS 非激活面板与 Windows 体验一致） */}
          {canDragOut && !copied && !dragging && (
            <div
              className={`pointer-events-none absolute left-1 top-1 flex h-4 w-4 items-center justify-center rounded bg-black/55 text-white/85 transition-opacity duration-150 ${
                isHovered ? "opacity-100" : "opacity-0 group-hover:opacity-100"
              }`}
            >
              <GripVertical className="h-2.5 w-2.5" />
            </div>
          )}

          {!canDragOut && (
            <div className="absolute bottom-1 left-1 flex items-center gap-0.5 rounded bg-black/78 px-1 py-0.5 text-[9px] font-medium text-amber-300">
              <CloudDownload className="h-2.5 w-2.5 animate-pulse" />
              <span>同步中</span>
            </div>
          )}

          {dragBlockedHint && (
            <div className="absolute inset-0 flex items-center justify-center bg-black/80 px-1.5 text-center text-[10px] font-medium text-amber-300">
              原图下载中
            </div>
          )}

          {dragging && (
            <div className="absolute inset-0 flex items-center justify-center bg-black/62 px-1 text-center text-[10px] font-semibold text-amber-200">
              拖向应用释放
            </div>
          )}

          {copied && (
            <div className="absolute inset-0 flex items-center justify-center gap-1 bg-black/64 text-[11px] font-semibold text-white">
              <Check className="h-3.5 w-3.5 stroke-[2.6] text-emerald-400" />
              <span>已复制</span>
            </div>
          )}

          <button
            type="button"
            data-delete="true"
            title="从绳上取下删除（3 秒内可撤销）"
            aria-label="删除截图"
            onClick={(e) => {
              e.stopPropagation();
              onRequestDelete(item);
            }}
            className={`absolute right-1 top-1 flex h-4.5 w-4.5 cursor-pointer items-center justify-center rounded-full bg-black/65 text-white/90 transition-all duration-150 hover:bg-red-600 group-focus-within:opacity-100 ${
              isHovered ? "opacity-100" : "opacity-0 group-hover:opacity-100"
            }`}
          >
            <X className="h-2.5 w-2.5 stroke-[2.5]" />
          </button>
        </div>

        <div
          style={{ color: "var(--ss-paper-ink)" }}
          className="ss-mono mt-1 flex items-center justify-between px-0.5 text-[9px] leading-none"
        >
          <span className="font-semibold tracking-wider">{frameNumber}A</span>
          <span className="opacity-80">{formatRelativeTime(item.created_at)}</span>
        </div>
      </div>
    </div>
  );
};
