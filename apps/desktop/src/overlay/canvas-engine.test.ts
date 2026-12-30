import { describe, expect, it } from "vitest";
import { AnnotationStack, applyPixelMosaic, intersectClippedRect } from "./canvas-engine";

describe("canvas-engine", () => {
  it("pushes and undoes annotation operations in LIFO order", () => {
    const stack = new AnnotationStack();
    stack.push({ kind: "rect", x: 10, y: 20, width: 100, height: 80, color: "#ef4444", lineWidth: 4 });
    stack.push({ kind: "text", x: 30, y: 40, text: "标注", color: "#ffffff", fontSize: 28 });
    expect(stack.length).toBe(2);

    const undone = stack.undo();
    expect(undone?.kind).toBe("text");
    expect(stack.length).toBe(1);

    stack.clear();
    expect(stack.length).toBe(0);
  });

  it("computes exact mosaic intersection when selection shrinks past left/top edge", () => {
    // 原马赛克在 [80..180, 90..190]，导出选区向右/下收缩至起点 (100, 110)，尺寸 200x200
    const inter = intersectClippedRect(
      { x: 80, y: 90, width: 100, height: 100 },
      100,
      110,
      200,
      200,
    );
    expect(inter).toEqual({ x: 0, y: 0, width: 80, height: 80 });

    // 完全落在选区外返回 null
    const outside = intersectClippedRect(
      { x: 10, y: 10, width: 50, height: 50 },
      100,
      100,
      200,
      200,
    );
    expect(outside).toBeNull();
  });

  it("averages RGB blocks inside mosaic region while leaving outside pixels untouched", () => {
    const w = 8;
    const h = 8;
    const buf = new Uint8ClampedArray(w * h * 4);

    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const idx = (y * w + x) * 4;
        if (x < 4 && y < 4) {
          const bright = x < 2;
          buf[idx] = bright ? 200 : 0;
          buf[idx + 1] = bright ? 100 : 0;
          buf[idx + 2] = bright ? 50 : 0;
          buf[idx + 3] = 255;
        } else {
          buf[idx] = 12;
          buf[idx + 1] = 34;
          buf[idx + 2] = 56;
          buf[idx + 3] = 255;
        }
      }
    }

    applyPixelMosaic(buf, w, h, { x: 0, y: 0, width: 4, height: 4 }, 4);

    expect(buf[0]).toBe(100);
    expect(buf[1]).toBe(50);
    expect(buf[2]).toBe(25);
    expect(buf[3]).toBe(255);

    const outsideIdx = (6 * w + 6) * 4;
    expect(buf[outsideIdx]).toBe(12);
    expect(buf[outsideIdx + 1]).toBe(34);
    expect(buf[outsideIdx + 2]).toBe(56);
  });
});
