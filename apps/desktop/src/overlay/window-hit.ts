import type { WindowRect } from "../shared/types";

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type ResizeHandle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";

/**
 * 归一化任意两点拖拽出的选区，并钳制到屏幕像素边界内
 */
export function normalizeRect(
  startX: number,
  startY: number,
  endX: number,
  endY: number,
  maxWidth: number,
  maxHeight: number,
): Rect {
  const x1 = Math.max(0, Math.min(maxWidth, Math.min(startX, endX)));
  const y1 = Math.max(0, Math.min(maxHeight, Math.min(startY, endY)));
  const x2 = Math.max(0, Math.min(maxWidth, Math.max(startX, endX)));
  const y2 = Math.max(0, Math.min(maxHeight, Math.max(startY, endY)));
  return {
    x: Math.round(x1),
    y: Math.round(y1),
    width: Math.round(x2 - x1),
    height: Math.round(y2 - y1),
  };
}

/**
 * 按 Z-Order 从前到后查找第一个覆盖光标坐标的顶级窗口，并裁剪到当前屏幕边界内。
 * 若没有窗口命中，返回整个屏幕矩形作为兜底（方便一键截全屏）。
 */
export function hitTestTopWindow(
  cursorX: number,
  cursorY: number,
  windows: WindowRect[],
  screenWidth: number,
  screenHeight: number,
): { rect: Rect; matchedWindow: WindowRect | null } {
  for (const win of windows) {
    if (win.width < 16 || win.height < 16) continue;
    const clipped = clipRectToScreen(win, screenWidth, screenHeight);
    if (clipped.width < 16 || clipped.height < 16) continue;

    if (
      cursorX >= clipped.x &&
      cursorX <= clipped.x + clipped.width &&
      cursorY >= clipped.y &&
      cursorY <= clipped.y + clipped.height
    ) {
      return { rect: clipped, matchedWindow: win };
    }
  }

  return {
    rect: { x: 0, y: 0, width: screenWidth, height: screenHeight },
    matchedWindow: null,
  };
}

export function clipRectToScreen(rect: Rect, screenWidth: number, screenHeight: number): Rect {
  const x1 = Math.max(0, Math.min(screenWidth, rect.x));
  const y1 = Math.max(0, Math.min(screenHeight, rect.y));
  const x2 = Math.max(0, Math.min(screenWidth, rect.x + rect.width));
  const y2 = Math.max(0, Math.min(screenHeight, rect.y + rect.height));
  return {
    x: Math.round(x1),
    y: Math.round(y1),
    width: Math.max(0, Math.round(x2 - x1)),
    height: Math.max(0, Math.round(y2 - y1)),
  };
}

/**
 * 通过 8 方向控制点微调选区边界，保证最小宽高 >= 12px 且不越界
 */
export function resizeRectByHandle(
  base: Rect,
  handle: ResizeHandle,
  dx: number,
  dy: number,
  maxWidth: number,
  maxHeight: number,
): Rect {
  const minSize = 12;
  let left = base.x;
  let top = base.y;
  let right = base.x + base.width;
  let bottom = base.y + base.height;

  if (handle.includes("w")) {
    left = Math.max(0, Math.min(right - minSize, left + dx));
  }
  if (handle.includes("e")) {
    right = Math.min(maxWidth, Math.max(left + minSize, right + dx));
  }
  if (handle.includes("n")) {
    top = Math.max(0, Math.min(bottom - minSize, top + dy));
  }
  if (handle.includes("s")) {
    bottom = Math.min(maxHeight, Math.max(top + minSize, bottom + dy));
  }

  return {
    x: Math.round(left),
    y: Math.round(top),
    width: Math.round(right - left),
    height: Math.round(bottom - top),
  };
}
