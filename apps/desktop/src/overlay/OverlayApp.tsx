import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { buildMockCaptureFrame, isTauriRuntime } from "../shared/preview-mock";
import {
  cancelCapture,
  commitCapture,
  fetchCapturePixels,
  getPendingCaptureMeta,
  notifyOverlayFrameReady,
  onCaptureReady,
  setOverlayImeFocus,
} from "../shared/tauri-bridge";
import type { CaptureSessionMeta, WindowRect } from "../shared/types";
import {
  AnnotationStack,
  renderAnnotationsToContext,
  type AnnotationOp,
  type AnnotationTool,
} from "./canvas-engine";
import {
  hitTestTopWindow,
  normalizeRect,
  resizeRectByHandle,
  type Rect,
  type ResizeHandle,
} from "./window-hit";
import { Loupe } from "./Loupe";
import { PRESET_COLORS, PRESET_SIZES, Toolbar, type SizePresetId } from "./Toolbar";

type Stage = "idle" | "selecting" | "editing";

interface PendingTextInput {
  px: number;
  py: number;
  value: string;
}

interface CursorTracker {
  clientX: number;
  clientY: number;
  px: number;
  py: number;
}

/** 四边隐形微调热区 + 四角精密 L 型取景器角标 */
const EDGE_HANDLES: { id: ResizeHandle; cursor: string; className: string }[] = [
  { id: "n", cursor: "ns-resize", className: "left-3 right-3 -top-1.5 h-3" },
  { id: "s", cursor: "ns-resize", className: "left-3 right-3 -bottom-1.5 h-3" },
  { id: "w", cursor: "ew-resize", className: "top-3 bottom-3 -left-1.5 w-3" },
  { id: "e", cursor: "ew-resize", className: "top-3 bottom-3 -right-1.5 w-3" },
  { id: "nw", cursor: "nwse-resize", className: "-left-2 -top-2 h-4 w-4" },
  { id: "ne", cursor: "nesw-resize", className: "-right-2 -top-2 h-4 w-4" },
  { id: "sw", cursor: "nesw-resize", className: "-left-2 -bottom-2 h-4 w-4" },
  { id: "se", cursor: "nwse-resize", className: "-right-2 -bottom-2 h-4 w-4" },
];

export const OverlayApp: React.FC = () => {
  const [session, setSession] = useState<CaptureSessionMeta | null>(null);
  const [stage, setStage] = useState<Stage>("idle");
  const [selection, setSelection] = useState<Rect | null>(null);
  const [hoveredWin, setHoveredWin] = useState<WindowRect | null>(null);
  const [activeTool, setActiveTool] = useState<AnnotationTool>("none");
  const [color, setColor] = useState<string>(PRESET_COLORS[0].value);
  const [sizeId, setSizeId] = useState<SizePresetId>("md");
  const [undoCount, setUndoCount] = useState(0);
  const [textInput, setTextInput] = useState<PendingTextInput | null>(null);
  const [cursor, setCursor] = useState<CursorTracker | null>(null);
  const [isMovingSelection, setIsMovingSelection] = useState(false);
  const [isResizing, setIsResizing] = useState(false);
  const [toolbarSize, setToolbarSize] = useState({ width: 256, height: 38 });
  const [canvasBox, setCanvasBox] = useState({ left: 0, top: 0, width: 0, height: 0 });

  const displayCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const baseCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const stackRef = useRef(new AnnotationStack());
  const previewOpRef = useRef<AnnotationOp | null>(null);
  const textAreaRef = useRef<HTMLTextAreaElement | null>(null);
  const sessionSeqRef = useRef(0);
  const loadedSessionIdRef = useRef<string | null>(null);
  const isComposingRef = useRef(false);

  const dragModeRef = useRef<
    | { kind: "none" }
    | { kind: "select"; startX: number; startY: number; moved: boolean }
    | { kind: "move"; startX: number; startY: number; base: Rect }
    | { kind: "resize"; handle: ResizeHandle; startX: number; startY: number; base: Rect }
    | { kind: "draw"; tool: "rect" | "mosaic"; startX: number; startY: number }
  >({ kind: "none" });

  const currentPreset = useMemo(
    () => PRESET_SIZES.find((p) => p.id === sizeId) ?? PRESET_SIZES[1],
    [sizeId],
  );

  // 持续监听画布实际 DOM 尺寸变化（窗口从预热尺寸切到全屏或混合 DPI 变化时实时对齐选区）
  useEffect(() => {
    const el = displayCanvasRef.current;
    if (!el) return;
    const syncBox = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        setCanvasBox((prev) =>
          prev.left === r.left &&
          prev.top === r.top &&
          prev.width === r.width &&
          prev.height === r.height
            ? prev
            : { left: r.left, top: r.top, width: r.width, height: r.height },
        );
      }
    };
    syncBox();
    const ro = new ResizeObserver(syncBox);
    ro.observe(el);
    window.addEventListener("resize", syncBox);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", syncBox);
    };
  }, []);

  const getCanvasMetrics = useCallback(() => {
    const canvas = displayCanvasRef.current;
    const pixW = session?.pixel_width || canvas?.width || 0;
    const pixH = session?.pixel_height || canvas?.height || 0;
    const cssW = canvasBox.width || window.innerWidth;
    const cssH = canvasBox.height || window.innerHeight;
    if (pixW === 0 || pixH === 0) {
      const s = session?.scale_factor ?? 1;
      return {
        left: canvasBox.left,
        top: canvasBox.top,
        scaleX: s,
        scaleY: s,
        cssW,
        cssH,
      };
    }
    return {
      left: canvasBox.left,
      top: canvasBox.top,
      scaleX: pixW / cssW,
      scaleY: pixH / cssH,
      cssW,
      cssH,
    };
  }, [canvasBox.height, canvasBox.left, canvasBox.top, canvasBox.width, session?.pixel_height, session?.pixel_width, session?.scale_factor]);

  const toPhysical = useCallback(
    (clientX: number, clientY: number) => {
      const m = getCanvasMetrics();
      return {
        px: Math.round((clientX - m.left) * m.scaleX),
        py: Math.round((clientY - m.top) * m.scaleY),
      };
    },
    [getCanvasMetrics],
  );

  const redrawCanvas = useCallback(() => {
    const canvas = displayCanvasRef.current;
    const base = baseCanvasRef.current;
    if (!canvas || !base) return;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return;
    renderAnnotationsToContext(ctx, base, stackRef.current.list(), previewOpRef.current);
  }, []);

  const loadFrameBuffer = useCallback(
    (meta: CaptureSessionMeta, buffer: ArrayBuffer, initialSelection?: Rect, initialStage: Stage = "selecting") => {
      stackRef.current.clear();
      previewOpRef.current = null;
      dragModeRef.current = { kind: "none" };
      isComposingRef.current = false;
      setUndoCount(0);
      setActiveTool("none");
      setTextInput(null);
      setHoveredWin(null);
      setSession(meta);
      setStage(initialStage);

      const rgba = new Uint8ClampedArray(buffer);
      const base = document.createElement("canvas");
      base.width = meta.pixel_width;
      base.height = meta.pixel_height;
      const baseCtx = base.getContext("2d", { willReadFrequently: true });
      if (baseCtx) {
        const imgData = new ImageData(rgba, meta.pixel_width, meta.pixel_height);
        baseCtx.putImageData(imgData, 0, 0);
      }
      baseCanvasRef.current = base;

      const display = displayCanvasRef.current;
      if (display) {
        display.width = meta.pixel_width;
        display.height = meta.pixel_height;
        const ctx = display.getContext("2d", { willReadFrequently: true });
        if (ctx) {
          ctx.drawImage(base, 0, 0);
        }
      }
      setSelection(
        initialSelection ?? { x: 0, y: 0, width: meta.pixel_width, height: meta.pixel_height },
      );
    },
    [],
  );

  const resetSession = useCallback(() => {
    sessionSeqRef.current += 1;
    loadedSessionIdRef.current = null;
    stackRef.current.clear();
    previewOpRef.current = null;
    dragModeRef.current = { kind: "none" };
    isComposingRef.current = false;
    setIsMovingSelection(false);
    setIsResizing(false);

    if (displayCanvasRef.current) {
      const ctx = displayCanvasRef.current.getContext("2d");
      ctx?.clearRect(0, 0, displayCanvasRef.current.width, displayCanvasRef.current.height);
      displayCanvasRef.current.width = 0;
      displayCanvasRef.current.height = 0;
    }
    if (baseCanvasRef.current) {
      baseCanvasRef.current.width = 0;
      baseCanvasRef.current.height = 0;
      baseCanvasRef.current = null;
    }

    setUndoCount(0);
    setActiveTool("none");
    setTextInput(null);
    setSelection(null);
    setHoveredWin(null);
    setStage("idle");
    setSession(null);
  }, []);

  // 桌面端监听 Rust 原始像素事件；浏览器实景预览模式自动加载模拟桌面帧
  useEffect(() => {
    if (!isTauriRuntime()) {
      const w = window.innerWidth || 1280;
      const h = window.innerHeight || 800;
      const { meta, rgba } = buildMockCaptureFrame(w, h);
      const demoRect = meta.windows[0];
      const previewStage =
        new URLSearchParams(window.location.search).get("stage") === "selecting"
          ? "selecting"
          : "editing";
      loadFrameBuffer(
        meta,
        rgba,
        { x: demoRect.x, y: demoRect.y, width: demoRect.width, height: demoRect.height },
        previewStage,
      );
      if (previewStage === "selecting") {
        setHoveredWin(demoRect);
        setCursor({
          clientX: demoRect.x + 28,
          clientY: demoRect.y + 68,
          px: demoRect.x + 28,
          py: demoRect.y + 68,
        });
      } else {
        setActiveTool("rect");
        setCursor({
          clientX: demoRect.x + demoRect.width - 12,
          clientY: demoRect.y + demoRect.height - 12,
          px: demoRect.x + demoRect.width - 12,
          py: demoRect.y + demoRect.height - 12,
        });
      }
      return;
    }

    let disposed = false;
    let unlisten: (() => void) | undefined;

    const handleSessionMeta = async (meta: CaptureSessionMeta) => {
      if (disposed || loadedSessionIdRef.current === meta.session_id) return;
      loadedSessionIdRef.current = meta.session_id;
      const mySeq = ++sessionSeqRef.current;

      try {
        const buffer = await fetchCapturePixels(meta.session_id);
        if (disposed || sessionSeqRef.current !== mySeq) return;
        loadFrameBuffer(meta, buffer);
        // 首帧 Canvas 绘制完成后立刻通知后端亮窗，确保双端冷态唤醒 0 白屏空帧闪烁
        void notifyOverlayFrameReady(meta.session_id);
      } catch (err) {
        if (sessionSeqRef.current === mySeq) {
          loadedSessionIdRef.current = null;
          console.error("Failed to fetch raw capture pixels:", err);
          await cancelCapture(meta.session_id);
          resetSession();
        }
      }
    };

    void onCaptureReady((meta) => {
      void handleSessionMeta(meta);
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
        // 按需冷重建窗口挂载完成后主动拉取一次已定格的会话，彻底消除冷启动事件竞态
        void getPendingCaptureMeta().then((pending) => {
          if (pending && !disposed) {
            void handleSessionMeta(pending);
          }
        });
      }
    });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [loadFrameBuffer, resetSession]);

  const isTextEditing = textInput !== null;
  useEffect(() => {
    if (!isTextEditing) return;
    let active = true;
    void setOverlayImeFocus(true).then(() => {
      if (active) {
        requestAnimationFrame(() => textAreaRef.current?.focus());
      }
    });
    return () => {
      active = false;
    };
  }, [isTextEditing]);

  const commitPendingText = useCallback(
    (pending: PendingTextInput | null) => {
      const m = getCanvasMetrics();
      if (pending && pending.value.trim()) {
        stackRef.current.push({
          kind: "text",
          x: pending.px,
          y: pending.py,
          text: pending.value,
          color,
          fontSize: Math.round(currentPreset.font * m.scaleY),
        });
        setUndoCount(stackRef.current.length);
        redrawCanvas();
      }
      isComposingRef.current = false;
      setTextInput(null);
    },
    [color, currentPreset.font, getCanvasMetrics, redrawCanvas],
  );

  const handleCancel = useCallback(async () => {
    const sid = session?.session_id;
    resetSession();
    if (sid) {
      await cancelCapture(sid);
    }
  }, [resetSession, session]);

  const handleConfirm = useCallback(async () => {
    if (!session || !selection || !baseCanvasRef.current) return;
    if (textInput) {
      commitPendingText(textInput);
    }
    if (selection.width < 2 || selection.height < 2) {
      await handleCancel();
      return;
    }

    const exportCanvas = document.createElement("canvas");
    exportCanvas.width = selection.width;
    exportCanvas.height = selection.height;
    const ctx = exportCanvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return;

    renderAnnotationsToContext(
      ctx,
      baseCanvasRef.current,
      stackRef.current.list(),
      null,
      selection,
    );
    const pixels = ctx.getImageData(0, 0, selection.width, selection.height);
    // 立即归零离屏导出画布，促使浏览器立刻释放 GPU backing store 降低截屏峰值内存
    exportCanvas.width = 0;
    exportCanvas.height = 0;
    const sid = session.session_id;
    const w = selection.width;
    const h = selection.height;

    if (isTauriRuntime()) {
      resetSession();
    }
    try {
      await commitCapture({
        sessionId: sid,
        width: w,
        height: h,
        rgbaBytes: new Uint8Array(pixels.data.buffer),
      });
    } catch (err) {
      console.error("commit_capture failed:", err);
    }
  }, [commitPendingText, handleCancel, resetSession, selection, session, textInput]);

  const handleUndo = useCallback(() => {
    if (textInput) {
      isComposingRef.current = false;
      setTextInput(null);
      return;
    }
    if (stackRef.current.undo()) {
      setUndoCount(stackRef.current.length);
      redrawCanvas();
    }
  }, [redrawCanvas, textInput]);

  useEffect(() => {
    if (stage === "idle") return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || isComposingRef.current || e.keyCode === 229) {
        return;
      }

      if (textInput) {
        if (e.key === "Escape") {
          e.preventDefault();
          setTextInput(null);
        } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey || !e.shiftKey)) {
          e.preventDefault();
          commitPendingText(textInput);
        }
        return;
      }

      if (e.key === "Escape") {
        e.preventDefault();
        void handleCancel();
      } else if (e.key === "Enter" && stage === "editing") {
        e.preventDefault();
        void handleConfirm();
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "z") {
        e.preventDefault();
        handleUndo();
      } else if (stage === "editing" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        if (e.key === "1") setActiveTool((t) => (t === "rect" ? "none" : "rect"));
        if (e.key === "2") setActiveTool((t) => (t === "mosaic" ? "none" : "mosaic"));
        if (e.key === "3") setActiveTool((t) => (t === "text" ? "none" : "text"));
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [commitPendingText, handleCancel, handleConfirm, handleUndo, stage, textInput]);

  const handleMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !session) return;
    const { px, py } = toPhysical(e.clientX, e.clientY);

    if (stage === "selecting") {
      dragModeRef.current = { kind: "select", startX: px, startY: py, moved: false };
      return;
    }

    if (stage === "editing" && selection) {
      if (textInput) {
        commitPendingText(textInput);
      }

      const insideSelection =
        px >= selection.x &&
        px <= selection.x + selection.width &&
        py >= selection.y &&
        py <= selection.y + selection.height;

      if (!insideSelection) return;

      if (activeTool === "rect" || activeTool === "mosaic") {
        dragModeRef.current = { kind: "draw", tool: activeTool, startX: px, startY: py };
      } else if (activeTool === "text") {
        setTextInput({ px, py, value: "" });
      } else {
        // 未激活工具时按住选区内部整体平移选区
        dragModeRef.current = { kind: "move", startX: px, startY: py, base: { ...selection } };
        setIsMovingSelection(true);
      }
    }
  };

  const handleMouseMove = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!session) return;
    const { px, py } = toPhysical(e.clientX, e.clientY);
    setCursor({ clientX: e.clientX, clientY: e.clientY, px, py });

    const m = getCanvasMetrics();
    const drag = dragModeRef.current;

    if (stage === "selecting") {
      if (drag.kind === "select") {
        const dist = Math.hypot(px - drag.startX, py - drag.startY);
        if (dist >= 5 * m.scaleX) {
          drag.moved = true;
          setHoveredWin(null);
          setSelection(
            normalizeRect(
              drag.startX,
              drag.startY,
              px,
              py,
              session.pixel_width,
              session.pixel_height,
            ),
          );
        }
      } else {
        const hit = hitTestTopWindow(
          px,
          py,
          session.windows,
          session.pixel_width,
          session.pixel_height,
        );
        setSelection(hit.rect);
        setHoveredWin(hit.matchedWindow);
      }
      return;
    }

    if (stage === "editing") {
      if (drag.kind === "move") {
        const dx = px - drag.startX;
        const dy = py - drag.startY;
        const nextX = Math.max(0, Math.min(session.pixel_width - drag.base.width, drag.base.x + dx));
        const nextY = Math.max(0, Math.min(session.pixel_height - drag.base.height, drag.base.y + dy));
        setSelection({
          x: Math.round(nextX),
          y: Math.round(nextY),
          width: drag.base.width,
          height: drag.base.height,
        });
        return;
      }

      if (drag.kind === "resize") {
        const next = resizeRectByHandle(
          drag.base,
          drag.handle,
          px - drag.startX,
          py - drag.startY,
          session.pixel_width,
          session.pixel_height,
        );
        setSelection(next);
        return;
      }

      if (drag.kind === "draw" && selection) {
        const clampedX = Math.max(selection.x, Math.min(selection.x + selection.width, px));
        const clampedY = Math.max(selection.y, Math.min(selection.y + selection.height, py));
        const r = normalizeRect(
          drag.startX,
          drag.startY,
          clampedX,
          clampedY,
          session.pixel_width,
          session.pixel_height,
        );
        previewOpRef.current =
          drag.tool === "rect"
            ? {
                kind: "rect",
                ...r,
                color,
                lineWidth: Math.round(currentPreset.stroke * m.scaleX),
              }
            : {
                kind: "mosaic",
                ...r,
                blockSize: Math.round(currentPreset.mosaic * m.scaleX),
              };
        redrawCanvas();
      }
    }
  };

  const handleMouseUp = () => {
    const drag = dragModeRef.current;
    dragModeRef.current = { kind: "none" };
    setIsMovingSelection(false);
    setIsResizing(false);

    if (stage === "selecting" && drag.kind === "select") {
      if (selection && selection.width >= 8 && selection.height >= 8) {
        setStage("editing");
      }
      return;
    }

    if (stage === "editing" && drag.kind === "draw" && previewOpRef.current) {
      const op = previewOpRef.current;
      previewOpRef.current = null;
      if ((op.kind === "rect" || op.kind === "mosaic") && op.width >= 4 && op.height >= 4) {
        stackRef.current.push(op);
        setUndoCount(stackRef.current.length);
      }
      redrawCanvas();
    }
  };

  const handleDoubleClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (stage !== "editing" || activeTool !== "none" || !selection) return;
    const { px, py } = toPhysical(e.clientX, e.clientY);
    const inside =
      px >= selection.x &&
      px <= selection.x + selection.width &&
      py >= selection.y &&
      py <= selection.y + selection.height;
    if (inside) {
      void handleConfirm();
    }
  };

  const startResize = (handle: ResizeHandle, e: React.MouseEvent) => {
    e.stopPropagation();
    if (!selection) return;
    const { px, py } = toPhysical(e.clientX, e.clientY);
    setIsResizing(true);
    dragModeRef.current = {
      kind: "resize",
      handle,
      startX: px,
      startY: py,
      base: { ...selection },
    };
  };

  const metrics = getCanvasMetrics();
  const cssSelection = useMemo(() => {
    if (!selection) return null;
    return {
      x: metrics.left + selection.x / metrics.scaleX,
      y: metrics.top + selection.y / metrics.scaleY,
      width: selection.width / metrics.scaleX,
      height: selection.height / metrics.scaleY,
    };
  }, [metrics.left, metrics.scaleX, metrics.scaleY, metrics.top, selection]);

  // 基于真实 DOM 测量的双层工具条定位（不写死宽度，绝不水平跳动或溢出）
  const toolbarLayout = useMemo(() => {
    if (!cssSelection) return { x: 0, y: 0, flipSubbarUp: false };
    const viewW = metrics.cssW;
    const viewH = metrics.cssH;
    const barW = toolbarSize.width;
    const barH = toolbarSize.height;
    const subbarReserve = activeTool !== "none" ? 44 : 0;

    let tx = cssSelection.x + cssSelection.width - barW;
    tx = Math.max(12, Math.min(viewW - barW - 12, tx));

    let ty = cssSelection.y + cssSelection.height + 10;
    let flipSubbarUp = false;

    if (ty + barH + subbarReserve > viewH - 12) {
      // 底部空间不足，放选区上方并让二级条朝上展开
      ty = cssSelection.y - barH - 10;
      flipSubbarUp = true;
      if (ty - subbarReserve < 12) {
        ty = cssSelection.y + cssSelection.height - barH - 12;
        flipSubbarUp = true;
      }
    }
    return { x: tx, y: ty, flipSubbarUp };
  }, [activeTool, cssSelection, metrics.cssH, metrics.cssW, toolbarSize.height, toolbarSize.width]);

  const showLoupe = (stage === "selecting" || isResizing) && cursor !== null;

  return (
    <div
      onMouseDown={handleMouseDown}
      onMouseMove={handleMouseMove}
      onMouseUp={handleMouseUp}
      onDoubleClick={handleDoubleClick}
      onContextMenu={(e) => {
        e.preventDefault();
        void handleCancel();
      }}
      className={`relative h-screen w-screen overflow-hidden ${
        stage === "selecting" || activeTool !== "none"
          ? "cursor-crosshair"
          : isMovingSelection
            ? "cursor-grabbing"
            : "cursor-default"
      }`}
    >
      <canvas ref={displayCanvasRef} className="pointer-events-none block h-full w-full" />

      {stage !== "idle" && cssSelection && selection && session && (
        <>
          {/* 暗色取景器镂空蒙版 + 1.5px 精密高亮框：使用相对画布百分比定位，任意缩放/DPI 下与底图像素 100% 锁死对齐 */}
          <div
            style={{
              left: `${(selection.x / session.pixel_width) * 100}%`,
              top: `${(selection.y / session.pixel_height) * 100}%`,
              width: `${(selection.width / session.pixel_width) * 100}%`,
              height: `${(selection.height / session.pixel_height) * 100}%`,
              borderColor: "var(--ss-accent)",
              boxShadow: "0 0 0 9999px rgba(8, 10, 15, 0.54)",
            }}
            className="pointer-events-none fixed z-10 border-[1.5px]"
          >
            {/* 四角精密 L 型光学角标 */}
            <span className="absolute -left-[2px] -top-[2px] h-2.5 w-2.5 border-l-2 border-t-2 border-white" />
            <span className="absolute -right-[2px] -top-[2px] h-2.5 w-2.5 border-r-2 border-t-2 border-white" />
            <span className="absolute -bottom-[2px] -left-[2px] h-2.5 w-2.5 border-b-2 border-l-2 border-white" />
            <span className="absolute -bottom-[2px] -right-[2px] h-2.5 w-2.5 border-b-2 border-r-2 border-white" />
          </div>

          {/* 尺寸与吸附窗口胶囊 */}
          <div
            style={{
              left: `max(10px, ${(selection.x / session.pixel_width) * 100}%)`,
              top:
                cssSelection.y >= 38
                  ? `calc(${(selection.y / session.pixel_height) * 100}% - 30px)`
                  : `calc(${(selection.y / session.pixel_height) * 100}% + 8px)`,
              backgroundColor: "var(--ss-surface)",
              borderColor: "var(--ss-hairline-strong)",
              boxShadow: "0 4px 14px rgba(0,0,0,0.28)",
              color: "var(--ss-ink)",
            }}
            className="pointer-events-none fixed z-20 flex items-center gap-2 rounded-lg border px-2 py-0.5 text-[11px] font-medium backdrop-blur-xl"
          >
            <span className="ss-mono" style={{ color: "var(--ss-accent)" }}>
              {selection.width} × {selection.height}
            </span>
            {stage === "selecting" && hoveredWin && (
              <span
                style={{ color: "var(--ss-ink-secondary)" }}
                className="max-w-[180px] truncate"
              >
                {hoveredWin.app_name || hoveredWin.title}
              </span>
            )}
            {stage === "editing" && activeTool === "none" && (
              <span style={{ color: "var(--ss-ink-muted)" }} className="text-[10px]">
                拖动平移 · 双击入架
              </span>
            )}
          </div>

          {/* 8 方向隐形边界拖拽热区（无视觉噪声圆点） */}
          {stage === "editing" && activeTool === "none" && (
            <div
              style={{
                left: `${(selection.x / session.pixel_width) * 100}%`,
                top: `${(selection.y / session.pixel_height) * 100}%`,
                width: `${(selection.width / session.pixel_width) * 100}%`,
                height: `${(selection.height / session.pixel_height) * 100}%`,
              }}
              className="pointer-events-none fixed z-20"
            >
              {EDGE_HANDLES.map((h) => (
                <div
                  key={h.id}
                  onMouseDown={(e) => startResize(h.id, e)}
                  style={{ cursor: h.cursor }}
                  className={`pointer-events-auto absolute ${h.className}`}
                />
              ))}
            </div>
          )}
        </>
      )}

      {/* 光学像素放大镜 */}
      {showLoupe && cursor && (
        <Loupe
          clientX={cursor.clientX}
          clientY={cursor.clientY}
          pixelX={cursor.px}
          pixelY={cursor.py}
          viewportWidth={metrics.cssW}
          viewportHeight={metrics.cssH}
          sourceCanvas={baseCanvasRef.current}
        />
      )}

      {/* 文字标注临时 IME 输入框 */}
      {textInput && (
        <textarea
          ref={textAreaRef}
          value={textInput.value}
          onChange={(e) => setTextInput({ ...textInput, value: e.target.value })}
          onCompositionStart={() => {
            isComposingRef.current = true;
          }}
          onCompositionEnd={() => {
            isComposingRef.current = false;
          }}
          onBlur={() => {
            if (!isComposingRef.current) {
              commitPendingText(textInput);
            }
          }}
          onMouseDown={(e) => e.stopPropagation()}
          placeholder="输入文字…"
          rows={1}
          style={{
            left: metrics.left + textInput.px / metrics.scaleX,
            top: metrics.top + textInput.py / metrics.scaleY,
            color,
            borderColor: "var(--ss-accent)",
            fontSize: `${currentPreset.font}px`,
            lineHeight: 1.32,
          }}
          className="fixed z-30 min-w-[140px] resize-none rounded-md border bg-black/55 px-2 py-0.5 font-semibold outline-none backdrop-blur-sm"
        />
      )}

      {/* 双层胶囊悬浮工具条 */}
      {stage === "editing" && (
        <Toolbar
          x={toolbarLayout.x}
          y={toolbarLayout.y}
          flipSubbarUp={toolbarLayout.flipSubbarUp}
          activeTool={activeTool}
          color={color}
          sizeId={sizeId}
          canUndo={undoCount > 0 || textInput !== null}
          onMeasureMain={setToolbarSize}
          onSelectTool={(t) => {
            if (textInput) commitPendingText(textInput);
            setActiveTool(t);
          }}
          onSelectColor={setColor}
          onSelectSize={setSizeId}
          onUndo={handleUndo}
          onCancel={() => void handleCancel()}
          onConfirm={() => void handleConfirm()}
        />
      )}
    </div>
  );
};
