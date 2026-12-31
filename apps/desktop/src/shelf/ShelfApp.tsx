import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Camera, Check, Cloud, CloudOff, MoveUpRight, RefreshCw, RotateCcw, Settings } from "lucide-react";
import { isTauriRuntime } from "../shared/preview-mock";
import {
  collapseShelfNow,
  copyShelfItem,
  deleteShelfItem,
  getSyncStatus,
  listShelfItems,
  notifyShelfReady,
  onShelfItemsUpdated,
  onShelfPeek,
  onShelfPointer,
  onShelfVisibilityChanged,
  onSyncStatusChanged,
  openSettingsWindow,
  setShelfHovered,
  setShelfMagnifyActive,
  toAssetUrl,
  triggerCapture,
} from "../shared/tauri-bridge";
import type { ShelfItem, SyncStatus } from "../shared/types";
import { ShelfCard, triggerNativeItemDrag } from "./ShelfCard";

interface PendingUndo {
  item: ShelfItem;
  timerId: number;
}

interface MagnifyState {
  item: ShelfItem;
  anchorY: number;
}

const DRAG_THRESHOLD_PX = 5;

export const ShelfApp: React.FC = () => {
  const [open, setOpen] = useState(!isTauriRuntime());
  const [spinePulse, setSpinePulse] = useState(false);
  const [items, setItems] = useState<ShelfItem[]>([]);
  const [magnify, setMagnify] = useState<MagnifyState | null>(null);
  const [previewDragging, setPreviewDragging] = useState(false);
  const [previewCopied, setPreviewCopied] = useState(false);
  const [pendingUndo, setPendingUndo] = useState<PendingUndo | null>(null);
  const [syncStatus, setSyncStatus] = useState<SyncStatus>({
    connected: false,
    configured: false,
    server_url: "",
    last_error: null,
    pending_count: 0,
  });

  const pendingUndoRef = useRef<PendingUndo | null>(null);
  pendingUndoRef.current = pendingUndo;
  const visibleItemsRef = useRef<ShelfItem[]>([]);
  const clearMagnifyTimerRef = useRef<number | null>(null);

  const cancelScheduledClearMagnify = useCallback(() => {
    if (clearMagnifyTimerRef.current !== null) {
      window.clearTimeout(clearMagnifyTimerRef.current);
      clearMagnifyTimerRef.current = null;
    }
  }, []);

  const scheduleClearMagnify = useCallback(() => {
    cancelScheduledClearMagnify();
    clearMagnifyTimerRef.current = window.setTimeout(() => {
      setMagnify(null);
      void setShelfMagnifyActive(false);
      clearMagnifyTimerRef.current = null;
    }, 240);
  }, [cancelScheduledClearMagnify]);

  useEffect(() => {
    void setShelfMagnifyActive(Boolean(open && magnify));
  }, [open, magnify]);

  useEffect(() => {
    let disposed = false;
    let visibilityEventReceived = false;

    const unlisteners: Promise<() => void>[] = [
      onShelfItemsUpdated((list) => {
        if (!disposed) setItems(list);
      }),
      onShelfVisibilityChanged((vis) => {
        if (!disposed) {
          visibilityEventReceived = true;
          if (vis) {
            // 单帧提交确保初始折叠态已落帧，再丝滑触发 60fps CSS 弹性滑出动效
            requestAnimationFrame(() => {
              if (!disposed) setOpen(true);
            });
          } else {
            setOpen(false);
            cancelScheduledClearMagnify();
            setMagnify(null);
            void setShelfMagnifyActive(false);
          }
        }
      }),
      onShelfPeek(() => {
        if (!disposed) {
          setSpinePulse(true);
          window.setTimeout(() => setSpinePulse(false), 1800);
        }
      }),
      onShelfPointer((pt) => {
        if (disposed) return;
        if (!pt.inside) {
          cancelScheduledClearMagnify();
          setMagnify((curr) => (curr ? null : curr));
          return;
        }
        const el = document.elementFromPoint(pt.x, pt.y) as HTMLElement | null;
        if (!el) return;
        const cardEl = el.closest("[data-shelf-card-id]") as HTMLElement | null;
        if (cardEl) {
          const cardId = cardEl.getAttribute("data-shelf-card-id");
          const matched = visibleItemsRef.current.find((it) => it.id === cardId);
          if (matched) {
            cancelScheduledClearMagnify();
            const rect = cardEl.getBoundingClientRect();
            const centerY = rect.top + rect.height / 2;
            setMagnify((curr) =>
              curr && curr.item.id === matched.id && Math.abs(curr.anchorY - centerY) < 2
                ? curr
                : { item: matched, anchorY: centerY },
            );
          }
          return;
        }
        if (el.closest("[data-shelf-magnify='true']")) {
          cancelScheduledClearMagnify();
          return;
        }
        scheduleClearMagnify();
      }),
      onSyncStatusChanged((st) => {
        if (!disposed) setSyncStatus(st);
      }),
    ];

    void Promise.all([listShelfItems(), getSyncStatus()]).then(([list, st]) => {
      if (disposed) return;
      setItems(list);
      setSyncStatus(st);
      if (!isTauriRuntime() && list.length > 0) {
        setMagnify({ item: list[0], anchorY: 220 });
      }
      // 通知后端相架首帧与数据已就绪；若处于待展开态则直接亮窗并单帧滑出，消除额外往返与白屏闪烁
      void Promise.all(unlisteners).then(() => {
        if (disposed) return;
        void notifyShelfReady().then((shouldOpen) => {
          if (!disposed && !visibilityEventReceived && shouldOpen) {
            requestAnimationFrame(() => {
              if (!disposed && !visibilityEventReceived) setOpen(true);
            });
          }
        });
      });
    });

    return () => {
      disposed = true;
      cancelScheduledClearMagnify();
      if (pendingUndoRef.current) {
        window.clearTimeout(pendingUndoRef.current.timerId);
        void deleteShelfItem(pendingUndoRef.current.item.id);
      }
      for (const p of unlisteners) {
        void p.then((fn) => fn());
      }
    };
  }, [cancelScheduledClearMagnify]);

  const commitPendingDeleteImmediately = useCallback(() => {
    const current = pendingUndoRef.current;
    if (!current) return;
    window.clearTimeout(current.timerId);
    setPendingUndo(null);
    void deleteShelfItem(current.item.id);
  }, []);

  const handleRequestDelete = useCallback(
    (item: ShelfItem) => {
      commitPendingDeleteImmediately();
      setMagnify((curr) => (curr?.item.id === item.id ? null : curr));
      const timerId = window.setTimeout(() => {
        setPendingUndo((prev) => {
          if (prev?.item.id === item.id) {
            void deleteShelfItem(item.id);
            return null;
          }
          return prev;
        });
      }, 3200);
      setPendingUndo({ item, timerId });
    },
    [commitPendingDeleteImmediately],
  );

  const handleUndoDelete = useCallback(() => {
    const current = pendingUndoRef.current;
    if (!current) return;
    window.clearTimeout(current.timerId);
    setPendingUndo(null);
  }, []);

  const handlePreviewMouseDown = (e: React.MouseEvent, item: ShelfItem) => {
    if (e.button !== 0) return;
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
      if (Math.hypot(me.clientX - startX, me.clientY - startY) >= DRAG_THRESHOLD_PX) {
        dragged = true;
        cleanup();
        void triggerNativeItemDrag(item, {
          onStart: () => setPreviewDragging(true),
          onEnd: () => setPreviewDragging(false),
        });
      }
    };

    const onUp = () => {
      cleanup();
      if (!dragged) {
        void copyShelfItem(item.id).then(() => {
          setPreviewCopied(true);
          window.setTimeout(() => setPreviewCopied(false), 1100);
        });
      }
    };

    window.addEventListener("mousemove", onMove, true);
    window.addEventListener("mouseup", onUp, true);
  };

  const visibleItems = useMemo(() => {
    if (!pendingUndo) return items;
    return items.filter((it) => it.id !== pendingUndo.item.id);
  }, [items, pendingUndo]);
  visibleItemsRef.current = visibleItems;

  const clampedMagnifyY = useMemo(() => {
    if (!magnify) return 220;
    const vh = typeof window !== "undefined" ? window.innerHeight : 680;
    return Math.max(155, Math.min(vh - 155, magnify.anchorY));
  }, [magnify]);

  const syncIcon = !syncStatus.configured ? (
    <CloudOff style={{ color: "var(--ss-ink-muted)" }} className="h-3 w-3" />
  ) : syncStatus.connected ? (
    <Cloud style={{ color: "var(--ss-success)" }} className="h-3 w-3" />
  ) : (
    <RefreshCw style={{ color: "var(--ss-warning)" }} className="h-3 w-3 animate-spin" />
  );

  return (
    <div
      onMouseDown={() => {
        if (open) {
          cancelScheduledClearMagnify();
          setMagnify(null);
          void collapseShelfNow();
        }
      }}
      className="relative flex h-full w-full items-stretch justify-end overflow-hidden bg-transparent"
    >
      {/* 收起态右侧边缘暖琥珀微脊指示条 */}
      <div
        data-visible={open ? "false" : "true"}
        data-pulse={spinePulse ? "true" : "false"}
        style={{
          backgroundColor: spinePulse ? "var(--ss-accent)" : "var(--ss-paper)",
          borderColor: "var(--ss-paper-edge)",
          boxShadow: "0 2px 10px rgba(0,0,0,0.32)",
        }}
        className="shelf-spine pointer-events-none fixed right-1 top-1/2 h-16 w-[4px] rounded-full border"
      />

      {/* 左侧可交互高清放大预览台：鼠标划过相片即可移入此处，直接按住拉出到任意应用或点击复制 */}
      {open && magnify && (
        <div
          key={magnify.item.id}
          data-shelf-magnify="true"
          onMouseEnter={() => {
            cancelScheduledClearMagnify();
            void setShelfHovered(true);
            void setShelfMagnifyActive(true);
          }}
          onMouseLeave={() => {
            scheduleClearMagnify();
            void setShelfHovered(false);
          }}
          onMouseDown={(e) => handlePreviewMouseDown(e, magnify.item)}
          style={{
            top: `${clampedMagnifyY}px`,
            right: "162px",
            backgroundColor: "var(--ss-paper)",
            borderColor: previewDragging ? "var(--ss-accent)" : "var(--ss-paper-edge)",
            boxShadow: "var(--ss-photo-shadow-hover)",
          }}
          className={`animate-magnify-pop fixed z-30 w-[284px] -translate-y-1/2 rounded-xl border p-2 ${
            previewDragging ? "cursor-grabbing opacity-85" : "cursor-grab"
          }`}
        >
          <div className="relative flex max-h-[246px] w-full items-center justify-center overflow-hidden rounded-[6px] bg-[#101012]">
            <img
              src={toAssetUrl(magnify.item.thumb_path)}
              alt="放大预览"
              draggable={false}
              className="pointer-events-none max-h-[246px] w-full select-none object-contain"
            />
            {previewCopied && (
              <div className="absolute inset-0 flex items-center justify-center gap-1.5 bg-black/62 text-xs font-semibold text-white">
                <Check className="h-4 w-4 stroke-[2.6] text-emerald-400" />
                <span>已复制原图</span>
              </div>
            )}
            {previewDragging && (
              <div className="absolute inset-0 flex items-center justify-center bg-black/60 text-xs font-semibold text-amber-200">
                拖向目标应用释放
              </div>
            )}
          </div>
          <div
            style={{ color: "var(--ss-paper-ink)" }}
            className="ss-mono mt-1.5 flex items-center justify-between px-0.5 text-[10px]"
          >
            <span>
              {magnify.item.width} × {magnify.item.height}
            </span>
            <span className="flex items-center gap-1">
              {magnify.item.image_ready ? (
                <>
                  <MoveUpRight className="h-3 w-3" style={{ color: "var(--ss-accent)" }} />
                  <span>按住拖出 · 点击复制</span>
                </>
              ) : (
                "原图同步中…"
              )}
            </span>
          </div>
        </div>
      )}

      {/* 右侧无底框暗房晾晒绳主体（宽 160px，完整区域均参与原生与 DOM 双重感应） */}
      <aside
        data-open={open ? "true" : "false"}
        onMouseDown={(e) => e.stopPropagation()}
        onMouseEnter={() => {
          cancelScheduledClearMagnify();
          void setShelfHovered(true);
        }}
        onMouseLeave={() => {
          void setShelfHovered(false);
          scheduleClearMagnify();
        }}
        className="shelf-drawer relative flex h-full w-[160px] flex-col items-center py-3 pr-2"
      >
        {/* 纵向贯穿暗房金属细绳（带细腻高光与投影） */}
        <div
          aria-hidden="true"
          style={{
            background:
              "linear-gradient(90deg, var(--ss-cord) 0%, var(--ss-cord-highlight) 48%, var(--ss-cord) 100%)",
            boxShadow: "1px 0 4px rgba(0,0,0,0.28)",
          }}
          className="pointer-events-none absolute bottom-4 left-1/2 top-4 w-[2px] -translate-x-1 rounded-full"
        />

        {/* 绳顶极简操控扣（品牌状态 + 一键截图 + 偏好设置） */}
        <div
          style={{
            backgroundColor: "var(--ss-surface)",
            borderColor: "var(--ss-hairline-strong)",
            boxShadow: "var(--ss-photo-shadow), var(--ss-rim-highlight)",
          }}
          className="relative z-20 mb-2 flex items-center gap-1 rounded-full border px-2 py-1 backdrop-blur-xl"
        >
          <button
            type="button"
            title={
              syncStatus.configured
                ? `跨设备已连 ${syncStatus.server_url}（点击查看）`
                : "跨设备同步 · 点击录入自建服务器"
            }
            aria-label="跨设备服务器同步入口"
            onClick={() => void openSettingsWindow("sync")}
            className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--ss-surface-hover)] active:scale-95"
          >
            {syncIcon}
          </button>

          <button
            type="button"
            title="立即截图（快捷键兜底）"
            aria-label="立即截图"
            onClick={() => void triggerCapture()}
            style={{ color: "var(--ss-ink)" }}
            className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--ss-surface-hover)] hover:text-[var(--ss-accent)] active:scale-95"
          >
            <Camera className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            title="偏好设置与权限检查"
            aria-label="打开偏好设置"
            onClick={() => void openSettingsWindow("general")}
            style={{ color: "var(--ss-ink-secondary)" }}
            className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-full transition-colors hover:bg-[var(--ss-surface-hover)] hover:text-[var(--ss-ink)] active:scale-95"
          >
            <Settings className="h-3.5 w-3.5" />
          </button>
        </div>

        {/* 垂挂在绳上的菲林照片队列 */}
        <main className="shelf-scroll relative z-10 flex w-full flex-1 flex-col items-center gap-1.5 overflow-y-auto px-1 pb-10 pt-0.5">
          {visibleItems.length === 0 ? (
            <div
              style={{
                backgroundColor: "var(--ss-paper)",
                borderColor: "var(--ss-paper-edge)",
                boxShadow: "var(--ss-photo-shadow)",
                color: "var(--ss-paper-ink)",
              }}
              className="mt-8 w-[122px] -rotate-2 rounded-[6px] border px-2.5 py-4 text-center text-[10px] leading-relaxed"
            >
              截图后会像底片一样夹在这里
            </div>
          ) : (
            visibleItems.map((item, idx) => (
              <ShelfCard
                key={item.id}
                item={item}
                index={idx}
                isHovered={magnify?.item.id === item.id}
                onHoverChange={(target, y) => {
                  cancelScheduledClearMagnify();
                  if (target) setMagnify({ item: target, anchorY: y });
                }}
                onRequestDelete={handleRequestDelete}
              />
            ))
          )}
        </main>

        {/* 3 秒轻量撤销删除胶囊 */}
        {pendingUndo && (
          <div
            style={{
              backgroundColor: "var(--ss-surface-elevated)",
              borderColor: "var(--ss-hairline-strong)",
              boxShadow: "var(--ss-shadow-float)",
            }}
            className="animate-subbar-in absolute bottom-3 left-1/2 z-30 flex -translate-x-1/2 items-center gap-2 whitespace-nowrap rounded-full border px-3 py-1 text-[11px] backdrop-blur-xl"
          >
            <span style={{ color: "var(--ss-ink-secondary)" }}>已取下</span>
            <button
              type="button"
              onClick={handleUndoDelete}
              style={{ color: "var(--ss-accent)" }}
              className="flex cursor-pointer items-center gap-0.5 font-semibold hover:underline"
            >
              <RotateCcw className="h-2.5 w-2.5" />
              <span>撤销</span>
            </button>
          </div>
        )}
      </aside>
    </div>
  );
};
