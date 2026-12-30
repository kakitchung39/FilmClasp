import React, { useEffect, useRef } from "react";
import { Check, Grid2x2, Square, Type, Undo2, X } from "lucide-react";
import { SegmentedControl } from "../shared/ui";
import type { AnnotationTool } from "./canvas-engine";

export const PRESET_COLORS = [
  { id: "red", value: "#EF4444", label: "朱红" },
  { id: "amber", value: "#F59E0B", label: "琥珀" },
  { id: "cobalt", value: "#2563EB", label: "钴蓝" },
  { id: "white", value: "#F8FAFC", label: "纯白" },
] as const;

export const PRESET_SIZES = [
  { id: "sm", label: "细", stroke: 3, mosaic: 12, font: 22 },
  { id: "md", label: "中", stroke: 5, mosaic: 18, font: 30 },
  { id: "lg", label: "粗", stroke: 8, mosaic: 26, font: 40 },
] as const;

export type SizePresetId = (typeof PRESET_SIZES)[number]["id"];

const SIZE_OPTIONS = PRESET_SIZES.map((p) => ({ value: p.id as SizePresetId, label: p.label }));

interface ToolbarProps {
  x: number;
  y: number;
  flipSubbarUp: boolean;
  activeTool: AnnotationTool;
  color: string;
  sizeId: SizePresetId;
  canUndo: boolean;
  onMeasureMain?: (size: { width: number; height: number }) => void;
  onSelectTool: (tool: AnnotationTool) => void;
  onSelectColor: (color: string) => void;
  onSelectSize: (sizeId: SizePresetId) => void;
  onUndo: () => void;
  onCancel: () => void;
  onConfirm: () => void;
}

/**
 * 双层胶囊悬浮工具条：
 * - 主胶囊保持紧凑固定宽度，切换工具时绝不水平跳动；
 * - 选中标注工具后，独立二级参数微胶囊平滑展开在主条下方（或贴底时自动上翻）。
 */
export const Toolbar: React.FC<ToolbarProps> = ({
  x,
  y,
  flipSubbarUp,
  activeTool,
  color,
  sizeId,
  canUndo,
  onMeasureMain,
  onSelectTool,
  onSelectColor,
  onSelectSize,
  onUndo,
  onCancel,
  onConfirm,
}) => {
  const mainRef = useRef<HTMLDivElement | null>(null);
  const showColorPicker = activeTool === "rect" || activeTool === "text";
  const showSubbar = activeTool !== "none";

  useEffect(() => {
    const el = mainRef.current;
    if (!el || !onMeasureMain) return;
    const report = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        onMeasureMain({ width: r.width, height: r.height });
      }
    };
    report();
    const ro = new ResizeObserver(report);
    ro.observe(el);
    return () => ro.disconnect();
  }, [onMeasureMain]);

  return (
    <div
      style={{ transform: `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0)` }}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      className="fixed left-0 top-0 z-30 flex flex-col items-end gap-1.5"
    >
      {/* 二级微胶囊（当主条靠近屏幕底边时自动翻转至上方） */}
      {showSubbar && flipSubbarUp && (
        <Subbar
          showColorPicker={showColorPicker}
          color={color}
          sizeId={sizeId}
          onSelectColor={onSelectColor}
          onSelectSize={onSelectSize}
        />
      )}

      {/* 主操作胶囊 */}
      <div
        ref={mainRef}
        style={{
          backgroundColor: "var(--ss-surface)",
          borderColor: "var(--ss-hairline-strong)",
          boxShadow: "var(--ss-shadow-float), var(--ss-rim-highlight)",
          color: "var(--ss-ink)",
        }}
        className="flex items-center gap-0.5 rounded-xl border px-1.5 py-1 backdrop-blur-2xl"
      >
        <ToolButton
          active={activeTool === "rect"}
          title="矩形框 (1)"
          onClick={() => onSelectTool(activeTool === "rect" ? "none" : "rect")}
        >
          <Square className="h-[15px] w-[15px]" />
        </ToolButton>

        <ToolButton
          active={activeTool === "mosaic"}
          title="马赛克 (2)"
          onClick={() => onSelectTool(activeTool === "mosaic" ? "none" : "mosaic")}
        >
          <Grid2x2 className="h-[15px] w-[15px]" />
        </ToolButton>

        <ToolButton
          active={activeTool === "text"}
          title="文字标注 (3)"
          onClick={() => onSelectTool(activeTool === "text" ? "none" : "text")}
        >
          <Type className="h-[15px] w-[15px]" />
        </ToolButton>

        <Divider />

        <ToolButton active={false} disabled={!canUndo} title="撤销 (⌘Z / Ctrl+Z)" onClick={onUndo}>
          <Undo2 className="h-[15px] w-[15px]" />
        </ToolButton>

        <ToolButton active={false} title="取消 (Esc)" onClick={onCancel}>
          <X className="h-[15px] w-[15px]" />
        </ToolButton>

        <button
          type="button"
          title="确认入架并复制 (Enter / 双击选区)"
          onClick={onConfirm}
          style={{
            backgroundColor: "var(--ss-accent)",
            color: "var(--ss-accent-fg)",
          }}
          className="ml-1 flex h-7 cursor-pointer items-center gap-1 rounded-lg px-2.5 text-xs font-semibold transition-all duration-150 hover:brightness-110 active:scale-[0.97]"
        >
          <Check className="h-3.5 w-3.5 stroke-[2.5]" />
          <span>入架</span>
        </button>
      </div>

      {showSubbar && !flipSubbarUp && (
        <Subbar
          showColorPicker={showColorPicker}
          color={color}
          sizeId={sizeId}
          onSelectColor={onSelectColor}
          onSelectSize={onSelectSize}
        />
      )}
    </div>
  );
};

interface SubbarProps {
  showColorPicker: boolean;
  color: string;
  sizeId: SizePresetId;
  onSelectColor: (color: string) => void;
  onSelectSize: (sizeId: SizePresetId) => void;
}

const Subbar: React.FC<SubbarProps> = ({
  showColorPicker,
  color,
  sizeId,
  onSelectColor,
  onSelectSize,
}) => (
  <div
    style={{
      backgroundColor: "var(--ss-surface)",
      borderColor: "var(--ss-hairline-strong)",
      boxShadow: "var(--ss-shadow-float), var(--ss-rim-highlight)",
    }}
    className="animate-subbar-in flex items-center gap-2 rounded-xl border px-2 py-1 backdrop-blur-2xl"
  >
    <SegmentedControl compact options={SIZE_OPTIONS} value={sizeId} onChange={onSelectSize} />

    {showColorPicker && (
      <>
        <Divider />
        <div className="flex items-center gap-1.5 pr-0.5">
          {PRESET_COLORS.map((c) => {
            const active = color === c.value;
            return (
              <button
                key={c.id}
                type="button"
                aria-label={c.label}
                title={c.label}
                onClick={() => onSelectColor(c.value)}
                style={{
                  backgroundColor: c.value,
                  boxShadow: active
                    ? "0 0 0 2px var(--ss-surface-solid), 0 0 0 3.5px var(--ss-accent)"
                    : "inset 0 0 0 1px rgba(0,0,0,0.22)",
                }}
                className="h-4 w-4 cursor-pointer rounded-full transition-transform duration-150 hover:scale-110"
              />
            );
          })}
        </div>
      </>
    )}
  </div>
);

const Divider: React.FC = () => (
  <div style={{ backgroundColor: "var(--ss-hairline-strong)" }} className="mx-1 h-4 w-px" />
);

interface ToolButtonProps {
  active: boolean;
  disabled?: boolean;
  title: string;
  onClick: () => void;
  children: React.ReactNode;
}

const ToolButton: React.FC<ToolButtonProps> = ({ active, disabled, title, onClick, children }) => (
  <button
    type="button"
    title={title}
    aria-label={title}
    disabled={disabled}
    onClick={onClick}
    style={
      disabled
        ? { color: "var(--ss-ink-muted)", opacity: 0.4 }
        : active
          ? { backgroundColor: "var(--ss-accent-soft)", color: "var(--ss-accent)" }
          : { color: "var(--ss-ink-secondary)" }
    }
    className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-lg transition-all duration-150 hover:bg-[var(--ss-surface-hover)] hover:text-[var(--ss-ink)] active:scale-95 disabled:cursor-not-allowed disabled:hover:bg-transparent"
  >
    {children}
  </button>
);
