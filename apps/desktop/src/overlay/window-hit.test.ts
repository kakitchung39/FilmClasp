import { describe, expect, it } from "vitest";
import { hitTestTopWindow, normalizeRect, resizeRectByHandle } from "./window-hit";
import type { WindowRect } from "../shared/types";

describe("window-hit", () => {
  const windows: WindowRect[] = [
    { id: 1, title: "Front", app_name: "Code", x: 100, y: 100, width: 400, height: 300 },
    { id: 2, title: "Back", app_name: "Safari", x: 50, y: 50, width: 800, height: 600 },
    { id: 3, title: "OffEdge", app_name: "Term", x: -40, y: 20, width: 200, height: 200 },
  ];

  it("picks topmost window by Z-Order and falls back to full screen", () => {
    const hitFront = hitTestTopWindow(200, 200, windows, 1920, 1080);
    expect(hitFront.matchedWindow?.id).toBe(1);

    const hitBack = hitTestTopWindow(600, 500, windows, 1920, 1080);
    expect(hitBack.matchedWindow?.id).toBe(2);

    const hitMiss = hitTestTopWindow(1500, 900, windows, 1920, 1080);
    expect(hitMiss.matchedWindow).toBeNull();
    expect(hitMiss.rect).toEqual({ x: 0, y: 0, width: 1920, height: 1080 });
  });

  it("clips partially off-screen window rects to display bounds", () => {
    const hit = hitTestTopWindow(20, 40, windows, 1920, 1080);
    expect(hit.matchedWindow?.id).toBe(3);
    expect(hit.rect).toEqual({ x: 0, y: 20, width: 160, height: 200 });
  });

  it("normalizes reverse drag and clamps out-of-bounds resize", () => {
    expect(normalizeRect(500, 400, 100, 50, 1920, 1080)).toEqual({
      x: 100,
      y: 50,
      width: 400,
      height: 350,
    });

    const resized = resizeRectByHandle(
      { x: 100, y: 100, width: 200, height: 200 },
      "nw",
      500,
      500,
      1920,
      1080,
    );
    expect(resized.width).toBe(12);
    expect(resized.height).toBe(12);
  });
});
