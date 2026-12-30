import React, { useEffect, useRef, useState } from "react";

interface LoupeProps {
  /** 逻辑 CSS 光标位置 */
  clientX: number;
  clientY: number;
  /** 物理像素光标坐标 */
  pixelX: number;
  pixelY: number;
  viewportWidth: number;
  viewportHeight: number;
  sourceCanvas: HTMLCanvasElement | null;
}

const LOUPE_SIZE = 120;
const SAMPLE_RADIUS = 7; // 采样 15x15 物理像素，8x 放大

function rgbToHex(r: number, g: number, b: number): string {
  return (
    "#" +
    [r, g, b]
      .map((n) => n.toString(16).padStart(2, "0"))
      .join("")
      .toUpperCase()
  );
}

/**
 * 光学像素级放大镜：用于框选与微调边界时精确对齐按钮/边框像素，零抗锯齿直显物理像素网格。
 */
export const Loupe: React.FC<LoupeProps> = ({
  clientX,
  clientY,
  pixelX,
  pixelY,
  viewportWidth,
  viewportHeight,
  sourceCanvas,
}) => {
  const zoomCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const [hexColor, setHexColor] = useState("#000000");

  useEffect(() => {
    const zoom = zoomCanvasRef.current;
    if (!zoom || !sourceCanvas || sourceCanvas.width === 0 || sourceCanvas.height === 0) return;

    const ctx = zoom.getContext("2d");
    const srcCtx = sourceCanvas.getContext("2d", { willReadFrequently: true });
    if (!ctx || !srcCtx) return;

    const sampleSide = SAMPLE_RADIUS * 2 + 1;
    const sx = Math.max(0, Math.min(sourceCanvas.width - 1, pixelX));
    const sy = Math.max(0, Math.min(sourceCanvas.height - 1, pixelY));

    ctx.fillStyle = "#0b0d12";
    ctx.fillRect(0, 0, LOUPE_SIZE, LOUPE_SIZE);
    ctx.imageSmoothingEnabled = false;

    ctx.drawImage(
      sourceCanvas,
      sx - SAMPLE_RADIUS,
      sy - SAMPLE_RADIUS,
      sampleSide,
      sampleSide,
      0,
      0,
      LOUPE_SIZE,
      LOUPE_SIZE,
    );

    // 中心 1px 精密取景十字准星
    const center = Math.floor(LOUPE_SIZE / 2);
    const cell = LOUPE_SIZE / sampleSide;
    ctx.strokeStyle = "rgba(59, 139, 255, 0.85)";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, center + 0.5);
    ctx.lineTo(LOUPE_SIZE, center + 0.5);
    ctx.moveTo(center + 0.5, 0);
    ctx.lineTo(center + 0.5, LOUPE_SIZE);
    ctx.stroke();

    ctx.strokeStyle = "#ffffff";
    ctx.strokeRect(
      Math.round(center - cell / 2) + 0.5,
      Math.round(center - cell / 2) + 0.5,
      Math.round(cell),
      Math.round(cell),
    );

    try {
      const px = srcCtx.getImageData(sx, sy, 1, 1).data;
      setHexColor(rgbToHex(px[0], px[1], px[2]));
    } catch {
      // ignore out of bounds
    }
  }, [pixelX, pixelY, sourceCanvas]);

  const cardW = LOUPE_SIZE + 8;
  const cardH = LOUPE_SIZE + 40;
  let left = clientX + 20;
  let top = clientY + 20;
  if (left + cardW > viewportWidth - 10) left = clientX - cardW - 20;
  if (top + cardH > viewportHeight - 10) top = clientY - cardH - 20;
  left = Math.max(8, left);
  top = Math.max(8, top);

  return (
    <div
      style={{
        transform: `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`,
        backgroundColor: "var(--ss-surface)",
        borderColor: "var(--ss-hairline-strong)",
        boxShadow: "var(--ss-shadow-float), var(--ss-rim-highlight)",
      }}
      className="pointer-events-none fixed left-0 top-0 z-40 overflow-hidden rounded-xl border p-1 backdrop-blur-xl"
    >
      <canvas
        ref={zoomCanvasRef}
        width={LOUPE_SIZE}
        height={LOUPE_SIZE}
        className="block rounded-lg border border-white/10"
      />
      <div className="ss-mono mt-1 flex items-center justify-between px-1 pb-0.5 text-[10px]">
        <span style={{ color: "var(--ss-ink)" }}>
          {pixelX},{pixelY}
        </span>
        <span className="flex items-center gap-1" style={{ color: "var(--ss-ink-secondary)" }}>
          <span
            style={{ backgroundColor: hexColor }}
            className="inline-block h-2.5 w-2.5 rounded-[3px] border border-white/25"
          />
          {hexColor}
        </span>
      </div>
    </div>
  );
};
