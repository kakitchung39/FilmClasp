import React from "react";
import { ChevronDown } from "lucide-react";

/** 原生桌面质感开关（替代浏览器裸 checkbox） */
interface ToggleSwitchProps {
  checked: boolean;
  onChange: (next: boolean) => void;
  ariaLabel: string;
  disabled?: boolean;
}

export const ToggleSwitch: React.FC<ToggleSwitchProps> = ({
  checked,
  onChange,
  ariaLabel,
  disabled,
}) => (
  <button
    type="button"
    role="switch"
    aria-label={ariaLabel}
    aria-checked={checked}
    disabled={disabled}
    onClick={() => onChange(!checked)}
    style={{
      backgroundColor: checked ? "var(--ss-accent)" : "var(--ss-surface-hover)",
    }}
    className="relative inline-flex h-[22px] w-[38px] shrink-0 cursor-pointer items-center rounded-full p-[2px] transition-colors duration-150 disabled:cursor-not-allowed disabled:opacity-50"
  >
    <span
      style={{
        transform: checked ? "translateX(16px)" : "translateX(0px)",
        boxShadow: "0 1px 3px rgba(0,0,0,0.28)",
      }}
      className="h-[18px] w-[18px] rounded-full bg-white transition-transform duration-180 ease-[cubic-bezier(0.22,1,0.36,1)]"
    />
  </button>
);

/** 分段选择器（用于 5–10 保留张数、线宽档位等离散选项） */
export interface SegmentedOption<T extends string | number> {
  value: T;
  label: string;
}

interface SegmentedControlProps<T extends string | number> {
  options: readonly SegmentedOption<T>[];
  value: T;
  onChange: (next: T) => void;
  compact?: boolean;
}

export function SegmentedControl<T extends string | number>({
  options,
  value,
  onChange,
  compact = false,
}: SegmentedControlProps<T>) {
  return (
    <div
      style={{
        backgroundColor: "var(--ss-surface-subtle)",
        borderColor: "var(--ss-hairline)",
      }}
      className="inline-flex items-center rounded-lg border p-0.5"
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={String(opt.value)}
            type="button"
            onClick={() => onChange(opt.value)}
            style={
              active
                ? {
                    backgroundColor: "var(--ss-surface-elevated)",
                    color: "var(--ss-ink)",
                    boxShadow: "0 1px 2px rgba(0,0,0,0.14)",
                  }
                : { color: "var(--ss-ink-secondary)" }
            }
            className={`ss-mono cursor-pointer rounded-md font-medium transition-all duration-150 ${
              compact ? "px-2 py-0.5 text-[11px]" : "min-w-[30px] px-2.5 py-1 text-xs"
            }`}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}

/** 物理键帽风格快捷键展示 */
export const KeycapSequence: React.FC<{ text: string; recording?: boolean }> = ({
  text,
  recording,
}) => {
  if (recording) {
    return (
      <span style={{ color: "var(--ss-accent)" }} className="text-xs font-medium">
        请按下新快捷键（Esc 取消）
      </span>
    );
  }

  const tokens = text.includes(" ")
    ? text.split(" ").filter(Boolean)
    : text.split("+").filter(Boolean);

  return (
    <span className="inline-flex items-center gap-1">
      {tokens.map((tok, idx) => (
        <kbd
          key={`${tok}-${idx}`}
          style={{
            backgroundColor: "var(--ss-surface-elevated)",
            borderColor: "var(--ss-hairline-strong)",
            color: "var(--ss-ink)",
            boxShadow: "0 1px 0 var(--ss-hairline-strong)",
          }}
          className="ss-mono inline-flex min-w-[22px] items-center justify-center rounded-[5px] border px-1.5 py-0.5 text-[11px] font-medium leading-none"
        >
          {tok}
        </kbd>
      ))}
    </span>
  );
};

/** 统一风格自定义外观下拉框（包裹原生 select 保留无障碍与键盘导航） */
interface StyledSelectProps {
  value: string;
  onChange: (value: string) => void;
  options: { value: string; label: string }[];
  ariaLabel: string;
}

export const StyledSelect: React.FC<StyledSelectProps> = ({
  value,
  onChange,
  options,
  ariaLabel,
}) => (
  <div className="relative inline-flex items-center">
    <select
      aria-label={ariaLabel}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      style={{
        backgroundColor: "var(--ss-surface-elevated)",
        borderColor: "var(--ss-hairline-strong)",
        color: "var(--ss-ink)",
      }}
      className="h-8 cursor-pointer appearance-none rounded-lg border pl-3 pr-8 text-xs font-medium outline-none transition-colors hover:border-[var(--ss-accent)]"
    >
      {options.map((opt) => (
        <option key={opt.value} value={opt.value}>
          {opt.label}
        </option>
      ))}
    </select>
    <ChevronDown
      style={{ color: "var(--ss-ink-secondary)" }}
      className="pointer-events-none absolute right-2.5 h-3.5 w-3.5"
    />
  </div>
);
