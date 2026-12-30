import { describe, expect, it } from "vitest";
import {
  displayShortcut,
  formatShortcutFromEvent,
  getShortcutConflictWarning,
} from "./shortcut-format";

describe("shortcut-format", () => {
  it("ignores bare modifier or plain letter without modifiers", () => {
    expect(
      formatShortcutFromEvent({
        key: "Control",
        code: "ControlLeft",
        ctrlKey: true,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      }),
    ).toBeNull();

    expect(
      formatShortcutFromEvent({
        key: "a",
        code: "KeyA",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      }),
    ).toBeNull();
  });

  it("formats standard combinations and standalone F-keys", () => {
    expect(
      formatShortcutFromEvent({
        key: "x",
        code: "KeyX",
        ctrlKey: false,
        altKey: true,
        shiftKey: true,
        metaKey: false,
      }),
    ).toBe("Alt+Shift+X");

    expect(
      formatShortcutFromEvent({
        key: "F2",
        code: "F2",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      }),
    ).toBe("F2");
  });

  it("warns on WeChat/system high-conflict shortcuts", () => {
    expect(getShortcutConflictWarning("Alt+A")).toContain("微信");
    expect(getShortcutConflictWarning("Alt+Shift+X")).toBeNull();
  });

  it("renders platform-friendly glyphs", () => {
    expect(displayShortcut("Meta+Shift+X", true)).toBe("⌘ ⇧ X");
    expect(displayShortcut("Meta+Shift+X", false)).toBe("Win+Shift+X");
  });
});
