/**
 * 快捷键规范化、人机可读展示与高冲突键预警工具。
 * 统一格式示例："Alt+Shift+A"、"Ctrl+Shift+S"、"Meta+Shift+X"、"F1"
 */

export interface KeyEventLike {
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}

const MODIFIER_ONLY_KEYS = new Set(["Control", "Alt", "Shift", "Meta", "OS"]);

/** 已知高频与微信/系统/远控冲突的组合键预警清单 */
const HIGH_CONFLICT_WARNINGS: Record<string, string> = {
  "Alt+A": "与微信 Windows 默认截图快捷键冲突，远控场景下极易抢占",
  "Ctrl+Meta+A": "与微信 macOS 默认截图快捷键冲突",
  "Meta+Shift+4": "与 macOS 系统自带截图快捷键冲突",
  "Meta+Shift+3": "与 macOS 系统自带全屏截图冲突",
  "Meta+Shift+S": "与 Windows 系统自带截图快捷键冲突",
};

function normalizeMainKey(key: string, code: string): string | null {
  if (MODIFIER_ONLY_KEYS.has(key)) return null;

  if (/^Key[A-Z]$/.test(code)) {
    return code.slice(3);
  }
  if (/^Digit[0-9]$/.test(code)) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }
  if (code === "Space") return "Space";
  if (code === "Backquote") return "`";
  if (key.length === 1 && /[a-zA-Z0-9]/.test(key)) {
    return key.toUpperCase();
  }
  return null;
}

export function formatShortcutFromEvent(e: KeyEventLike): string | null {
  const mainKey = normalizeMainKey(e.key, e.code);
  if (!mainKey) return null;

  const isFunctionKey = /^F([1-9]|1[0-2])$/.test(mainKey);
  const parts: string[] = [];
  if (e.ctrlKey) parts.push("Ctrl");
  if (e.altKey) parts.push("Alt");
  if (e.shiftKey) parts.push("Shift");
  if (e.metaKey) parts.push("Meta");

  // 普通字母/数字必须搭配至少一个修饰键；F1-F12 允许单键
  if (parts.length === 0 && !isFunctionKey) {
    return null;
  }

  parts.push(mainKey);
  return parts.join("+");
}

export function getShortcutConflictWarning(shortcut: string): string | null {
  return HIGH_CONFLICT_WARNINGS[shortcut] ?? null;
}

export function displayShortcut(shortcut: string, isMac: boolean): string {
  if (!shortcut) return "未设置";
  if (!isMac) return shortcut.replace("Meta", "Win");
  return shortcut
    .split("+")
    .map((part) => {
      switch (part) {
        case "Meta":
          return "⌘";
        case "Alt":
          return "⌥";
        case "Shift":
          return "⇧";
        case "Ctrl":
          return "⌃";
        default:
          return part;
      }
    })
    .join(" ");
}
