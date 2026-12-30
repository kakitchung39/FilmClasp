/**
 * 原生 HTML5 Canvas 极简扁平指令栈标注引擎。
 * 仅支持矩形框、马赛克、文字标注与多步撤销；落笔即固化。
 */

import type { Rect } from "./window-hit";

export type AnnotationTool = "none" | "rect" | "mosaic" | "text";

export type AnnotationOp =
  | {
      kind: "rect";
      x: number;
      y: number;
      width: number;
      height: number;
      color: string;
      lineWidth: number;
    }
  | {
      kind: "mosaic";
      x: number;
      y: number;
      width: number;
      height: number;
      blockSize: number;
    }
  | {
      kind: "text";
      x: number;
      y: number;
      text: string;
      color: string;
      fontSize: number;
    };

export class AnnotationStack {
  private ops: AnnotationOp[] = [];

  push(op: AnnotationOp): void {
    this.ops.push(op);
  }

  undo(): AnnotationOp | undefined {
    return this.ops.pop();
  }

  clear(): void {
    this.ops = [];
  }

  list(): readonly AnnotationOp[] {
    return this.ops;
  }

  get length(): number {
    return this.ops.length;
  }
}

/**
 * 精确计算标注矩形与目标裁剪区域（本地坐标系 [0, targetW] x [0, targetH]）的交集（修复 M09）
 */
export function intersectClippedRect(
  opRect: Rect,
  offsetX: number,
  offsetY: number,
  targetW: number,
  targetH: number,
): Rect | null {
  const left = Math.max(0, Math.floor(opRect.x - offsetX));
  const top = Math.max(0, Math.floor(opRect.y - offsetY));
  const right = Math.min(targetW, Math.ceil(opRect.x + opRect.width - offsetX));
  const bottom = Math.min(targetH, Math.ceil(opRect.y + opRect.height - offsetY));

  const width = right - left;
  const height = bottom - top;
  if (width <= 0 || height <= 0) {
    return null;
  }
  return { x: left, y: top, width, height };
}

/**
 * 纯像素块化马赛克算法
 */
export function applyPixelMosaic(
  data: Uint8ClampedArray,
  imgWidth: number,
  imgHeight: number,
  region: Rect,
  blockSize: number,
): void {
  const step = Math.max(4, Math.round(blockSize));
  const xStart = Math.max(0, Math.floor(region.x));
  const yStart = Math.max(0, Math.floor(region.y));
  const xEnd = Math.min(imgWidth, Math.ceil(region.x + region.width));
  const yEnd = Math.min(imgHeight, Math.ceil(region.y + region.height));

  for (let by = yStart; by < yEnd; by += step) {
    const bh = Math.min(step, yEnd - by);
    for (let bx = xStart; bx < xEnd; bx += step) {
      const bw = Math.min(step, xEnd - bx);
      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;
      let count = 0;

      for (let py = by; py < by + bh; py++) {
        for (let px = bx; px < bx + bw; px++) {
          const idx = (py * imgWidth + px) * 4;
          r += data[idx];
          g += data[idx + 1];
          b += data[idx + 2];
          a += data[idx + 3];
          count++;
        }
      }

      if (count === 0) continue;
      const avgR = Math.round(r / count);
      const avgG = Math.round(g / count);
      const avgB = Math.round(b / count);
      const avgA = Math.round(a / count);

      for (let py = by; py < by + bh; py++) {
        for (let px = bx; px < bx + bw; px++) {
          const idx = (py * imgWidth + px) * 4;
          data[idx] = avgR;
          data[idx + 1] = avgG;
          data[idx + 2] = avgB;
          data[idx + 3] = avgA;
        }
      }
    }
  }
}

export function renderAnnotationsToContext(
  ctx: CanvasRenderingContext2D,
  baseCanvas: HTMLCanvasElement,
  ops: readonly AnnotationOp[],
  previewOp: AnnotationOp | null,
  clipRegion?: Rect,
): void {
  const offsetX = clipRegion ? clipRegion.x : 0;
  const offsetY = clipRegion ? clipRegion.y : 0;
  const targetW = clipRegion ? clipRegion.width : baseCanvas.width;
  const targetH = clipRegion ? clipRegion.height : baseCanvas.height;

  ctx.clearRect(0, 0, targetW, targetH);
  ctx.drawImage(baseCanvas, offsetX, offsetY, targetW, targetH, 0, 0, targetW, targetH);

  const allOps = previewOp ? [...ops, previewOp] : ops;
  for (const op of allOps) {
    switch (op.kind) {
      case "mosaic": {
        const inter = intersectClippedRect(op, offsetX, offsetY, targetW, targetH);
        if (inter) {
          const imgData = ctx.getImageData(inter.x, inter.y, inter.width, inter.height);
          applyPixelMosaic(
            imgData.data,
            inter.width,
            inter.height,
            { x: 0, y: 0, width: inter.width, height: inter.height },
            op.blockSize,
          );
          ctx.putImageData(imgData, inter.x, inter.y);
        }
        break;
      }
      case "rect": {
        ctx.save();
        ctx.strokeStyle = op.color;
        ctx.lineWidth = op.lineWidth;
        ctx.lineJoin = "round";
        ctx.strokeRect(op.x - offsetX, op.y - offsetY, op.width, op.height);
        ctx.restore();
        break;
      }
      case "text": {
        if (!op.text.trim()) break;
        ctx.save();
        ctx.font = `600 ${op.fontSize}px -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif`;
        ctx.textBaseline = "top";
        const lines = op.text.split("\n");
        const lineHeight = Math.round(op.fontSize * 1.32);
        lines.forEach((line, i) => {
          const drawX = op.x - offsetX;
          const drawY = op.y - offsetY + i * lineHeight;
          ctx.lineWidth = Math.max(2, Math.round(op.fontSize * 0.14));
          ctx.strokeStyle = "rgba(0, 0, 0, 0.55)";
          ctx.lineJoin = "round";
          ctx.strokeText(line, drawX, drawY);
          ctx.fillStyle = op.color;
          ctx.fillText(line, drawX, drawY);
        });
        ctx.restore();
        break;
      }
    }
  }
}
