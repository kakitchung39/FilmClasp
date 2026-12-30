import React, { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  Cloud,
  Copy,
  KeyRound,
  LogOut,
  Radio,
  RefreshCw,
  RotateCw,
  ShieldCheck,
  SlidersHorizontal,
} from "lucide-react";
import {
  displayShortcut,
  formatShortcutFromEvent,
  getShortcutConflictWarning,
} from "../shared/shortcut-format";
import {
  checkPermissions,
  connectSyncServer,
  disconnectSyncServer,
  forceSyncNow,
  getSettings,
  getSyncStatus,
  listMonitors,
  onPermissionRequired,
  onSettingsSwitchTab,
  onSyncStatusChanged,
  openSystemPermissionSettings,
  probeSyncServer,
  relaunchApp,
  restartHotkeyListener,
  setHotkeyCapturePaused,
  updateSettings,
} from "../shared/tauri-bridge";
import {
  KeycapSequence,
  SegmentedControl,
  StyledSelect,
  ToggleSwitch,
} from "../shared/ui";
import type {
  AppSettings,
  MonitorInfo,
  PermissionStatus,
  ServerProbeResult,
  SettingsPatch,
  SyncStatus,
} from "../shared/types";

type MiniTab = "general" | "sync";

const SHELF_LIMIT_OPTIONS = [5, 6, 7, 8, 9, 10].map((n) => ({
  value: n,
  label: String(n),
}));

/**
 * FilmClasp 影夹 · 精致暗房迷你偏好设置窗（390×510）：
 * - 顶部品牌标识 + 双 Tab（常规 / 跨设备同步）；
 * - 常规页常驻「屏幕录制」与「辅助功能/热键引擎」实时检测灯与一键重启生效入口，绝不隐藏或裁切；
 * - 同步页支持一键连通性探测与裸 IP 自签指纹自动捕获（TOFU），无需手工抄写 64 位哈希。
 */
export const SettingsApp: React.FC = () => {
  const initialTab: MiniTab =
    new URLSearchParams(window.location.search).get("tab") === "sync" ? "sync" : "general";

  const [tab, setTab] = useState<MiniTab>(initialTab);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [monitors, setMonitors] = useState<MonitorInfo[]>([]);
  const [perms, setPerms] = useState<PermissionStatus | null>(null);
  const [syncStatus, setSyncStatus] = useState<SyncStatus | null>(null);
  const [recordingField, setRecordingField] = useState<
    "capture_shortcut" | "shelf_shortcut" | null
  >(null);
  const [highlightScreenPerm, setHighlightScreenPerm] = useState(false);

  const [serverUrl, setServerUrl] = useState("");
  const [certFingerprint, setCertFingerprint] = useState("");
  const [syncBusy, setSyncBusy] = useState(false);
  const [probeBusy, setProbeBusy] = useState(false);
  const [probeResult, setProbeResult] = useState<ServerProbeResult | null>(null);
  const [showDeployGuide, setShowDeployGuide] = useState(false);
  const [toast, setToast] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  const isMac = perms?.platform === "macos";

  const showToast = useCallback((kind: "ok" | "err", text: string) => {
    setToast({ kind, text });
    window.setTimeout(() => {
      setToast((curr) => (curr?.text === text ? null : curr));
    }, 2800);
  }, []);

  const refreshPermissions = useCallback(async (withToast = false) => {
    const p = await checkPermissions();
    setPerms(p);
    if (p.screen_recording) setHighlightScreenPerm(false);
    if (withToast) {
      showToast(
        p.screen_recording ? "ok" : "err",
        p.screen_recording ? "录屏权限已生效" : "录屏权限仍未生效（开关已开请点重启生效）",
      );
    }
  }, [showToast]);

  useEffect(() => {
    let disposed = false;
    let unlistenSync: (() => void) | undefined;
    let unlistenPerm: (() => void) | undefined;
    let unlistenTab: (() => void) | undefined;

    void (async () => {
      const [s, m, p, st] = await Promise.all([
        getSettings(),
        listMonitors(),
        checkPermissions(),
        getSyncStatus(),
      ]);
      if (disposed) return;
      setSettings(s);
      setMonitors(m);
      setPerms(p);
      setSyncStatus(st);
      setServerUrl(s.server_url || "");
      setCertFingerprint(s.cert_fingerprint || "");
    })();

    void onSyncStatusChanged((st) => {
      if (!disposed) setSyncStatus(st);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenSync = fn;
    });

    void onPermissionRequired(() => {
      if (!disposed) {
        setTab("general");
        setHighlightScreenPerm(true);
        void refreshPermissions(false);
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlistenPerm = fn;
    });

    void onSettingsSwitchTab((nextTab) => {
      if (!disposed) setTab(nextTab);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenTab = fn;
    });

    // 窗口重新聚焦时自动复查 macOS 权限状态
    const onFocus = () => void refreshPermissions(false);
    window.addEventListener("focus", onFocus);

    return () => {
      disposed = true;
      unlistenSync?.();
      unlistenPerm?.();
      unlistenTab?.();
      window.removeEventListener("focus", onFocus);
    };
  }, [refreshPermissions]);

  useEffect(() => {
    if (!recordingField || !settings) return;
    // 仅在真正录制新快捷键时临时暂停系统全局热键，其余时段即使设置窗开着也保持全局热键完全可用
    void setHotkeyCapturePaused(true);
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setRecordingField(null);
        return;
      }
      const formatted = formatShortcutFromEvent(e);
      if (!formatted) return;

      setRecordingField(null);
      void updateSettings({ [recordingField]: formatted })
        .then((next) => {
          setSettings(next);
          showToast("ok", `已设为 ${displayShortcut(formatted, isMac)}`);
        })
        .catch((err) => showToast("err", String(err)));
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      void setHotkeyCapturePaused(false);
    };
  }, [isMac, recordingField, settings, showToast]);

  const patchAndSave = async (patch: SettingsPatch) => {
    try {
      const next = await updateSettings(patch);
      setSettings(next);
    } catch (err) {
      showToast("err", String(err));
    }
  };

  const handleProbeServer = async () => {
    if (!serverUrl.trim()) {
      showToast("err", "请先输入服务器地址（如 https://IP:8443）");
      return;
    }
    setProbeBusy(true);
    setProbeResult(null);
    try {
      const res = await probeSyncServer(serverUrl.trim());
      setProbeResult(res);
      if (res.reachable && res.tls_trusted_by_system) {
        setCertFingerprint("");
      }
    } catch (err) {
      showToast("err", String(err));
    } finally {
      setProbeBusy(false);
    }
  };

  const handleConnect = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!serverUrl.trim()) {
      showToast("err", "请填写自建服务器 HTTPS 地址");
      return;
    }
    setSyncBusy(true);
    try {
      const st = await connectSyncServer({
        serverUrl: serverUrl.trim(),
        certFingerprint: certFingerprint.trim(),
      });
      setSyncStatus(st);
      setProbeResult(null);
      showToast("ok", "跨设备同步已开启");
    } catch (err) {
      showToast("err", String(err));
    } finally {
      setSyncBusy(false);
    }
  };

  const handleDisconnect = async () => {
    setSyncBusy(true);
    try {
      const st = await disconnectSyncServer();
      setSyncStatus(st);
      showToast("ok", "已切回纯本地模式");
    } finally {
      setSyncBusy(false);
    }
  };

  const handleForceSync = async () => {
    const st = await forceSyncNow();
    setSyncStatus(st);
    showToast("ok", "已触发双端同步对账");
  };

  const handleReinitHotkeys = async () => {
    try {
      await restartHotkeyListener();
      await refreshPermissions(false);
      showToast("ok", "全局热键已刷新");
    } catch (err) {
      showToast("err", String(err));
    }
  };

  if (!settings) {
    return (
      <div
        style={{ backgroundColor: "var(--ss-surface-solid)", color: "var(--ss-ink-muted)" }}
        className="flex h-full w-full items-center justify-center text-xs"
      >
        加载中…
      </div>
    );
  }

  const captureWarning = getShortcutConflictWarning(settings.capture_shortcut);
  const monitorOptions = [
    { value: "", label: "主显示器" },
    ...monitors.map((m) => ({
      value: String(m.id),
      label: m.is_primary ? `${m.name} · 主屏` : m.name,
    })),
  ];

  const hotkeyLabel =
    perms?.hotkey_engine === "dual"
      ? "双引擎激活"
      : perms?.hotkey_engine === "carbon"
        ? "系统热键就绪"
        : perms?.hotkey_engine === "cgeventtap"
          ? "辅助监听就绪"
          : perms?.hotkey_engine === "win32"
            ? "Win32 钩子就绪"
            : "待激活";

  return (
    <div
      style={{ backgroundColor: "var(--ss-surface-solid)", color: "var(--ss-ink)" }}
      className="relative flex h-full w-full flex-col overflow-hidden text-[12px]"
    >
      {/* 顶部暗房品牌标识 + 简洁分段切换 */}
      <header
        style={{
          backgroundColor: "var(--ss-surface-sidebar)",
          borderColor: "var(--ss-hairline)",
        }}
        className="flex shrink-0 items-center justify-between border-b px-4 py-3"
      >
        <div className="flex items-center gap-2.5">
          <img
            src="/brand-icon.png"
            alt="FilmClasp 影夹"
            className="h-7 w-7 rounded-[7px] shadow-[0_2px_6px_rgba(0,0,0,0.28)]"
          />
          <div className="leading-tight">
            <div className="text-[13px] font-semibold tracking-tight">FilmClasp 影夹</div>
            <div className="text-[10px]" style={{ color: "var(--ss-ink-muted)" }}>
              暗房菲林截屏与双端同步
            </div>
          </div>
        </div>

        <div
          style={{
            backgroundColor: "var(--ss-surface-subtle)",
            borderColor: "var(--ss-hairline)",
          }}
          className="flex items-center gap-0.5 rounded-lg border p-0.5"
        >
          <TabPill
            active={tab === "general"}
            onClick={() => setTab("general")}
            icon={<SlidersHorizontal className="h-3.5 w-3.5" />}
            label="常规"
            dotColor={isMac && perms && !perms.screen_recording ? "var(--ss-warning)" : undefined}
          />
          <TabPill
            active={tab === "sync"}
            onClick={() => setTab("sync")}
            icon={<Cloud className="h-3.5 w-3.5" />}
            label="同步"
            dotColor={
              syncStatus?.configured
                ? syncStatus.connected
                  ? "var(--ss-success)"
                  : "var(--ss-warning)"
                : undefined
            }
          />
        </div>
      </header>

      {/* 主内容区 */}
      <main className="shelf-scroll flex-1 space-y-3 overflow-y-auto px-4 py-3.5">
        {tab === "general" ? (
          <>
            {/* macOS 常驻权限与热键状态区：随时一眼确认权限是否真正生效，不再隐藏或裁切 */}
            {isMac && perms && (
              <section
                style={{
                  backgroundColor: "var(--ss-surface-elevated)",
                  borderColor:
                    highlightScreenPerm || !perms.screen_recording
                      ? "var(--ss-warning)"
                      : "var(--ss-hairline)",
                }}
                className="rounded-xl border px-3 py-2.5"
              >
                <div className="mb-2 flex items-center justify-between">
                  <div className="flex items-center gap-1.5 text-[11px] font-semibold">
                    <ShieldCheck
                      className="h-3.5 w-3.5"
                      style={{
                        color: perms.screen_recording
                          ? "var(--ss-success)"
                          : "var(--ss-warning)",
                      }}
                    />
                    <span>系统权限与热键诊断</span>
                  </div>
                  <button
                    type="button"
                    onClick={() => void refreshPermissions(true)}
                    style={{ color: "var(--ss-ink-secondary)" }}
                    className="flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[10px] transition-colors hover:bg-[var(--ss-surface-hover)] hover:text-[var(--ss-ink)]"
                  >
                    <RefreshCw className="h-2.5 w-2.5" />
                    <span>复检</span>
                  </button>
                </div>

                <div className="space-y-2">
                  {/* 屏幕录制状态行 */}
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        style={{
                          backgroundColor: perms.screen_recording
                            ? "var(--ss-success)"
                            : "var(--ss-warning)",
                        }}
                        className="h-2 w-2 shrink-0 rounded-full"
                      />
                      <div>
                        <div className="text-[11.5px] font-medium leading-tight">屏幕录制</div>
                        <div className="text-[10px]" style={{ color: "var(--ss-ink-muted)" }}>
                          {perms.screen_recording
                            ? "已生效，可正常截取任意窗口"
                            : "未生效（否则截屏呈纯黑；开开关后需重启）"}
                        </div>
                      </div>
                    </div>

                    {perms.screen_recording ? (
                      <span
                        style={{
                          backgroundColor: "var(--ss-success-soft)",
                          color: "var(--ss-success)",
                        }}
                        className="shrink-0 rounded-md px-2 py-0.5 text-[10px] font-semibold"
                      >
                        已开启
                      </span>
                    ) : (
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          onClick={() => void openSystemPermissionSettings("screen")}
                          style={{
                            backgroundColor: "var(--ss-warning-soft)",
                            color: "var(--ss-warning)",
                          }}
                          className="cursor-pointer rounded-md px-2 py-1 text-[10.5px] font-semibold hover:brightness-105"
                        >
                          去开启
                        </button>
                        <button
                          type="button"
                          title="开启开关后点击重启使 macOS 录屏权限立即生效"
                          onClick={() => void relaunchApp()}
                          style={{
                            backgroundColor: "var(--ss-accent)",
                            color: "var(--ss-accent-fg)",
                          }}
                          className="flex cursor-pointer items-center gap-0.5 rounded-md px-2 py-1 text-[10.5px] font-semibold hover:brightness-110"
                        >
                          <RotateCw className="h-2.5 w-2.5" />
                          <span>重启</span>
                        </button>
                      </div>
                    )}
                  </div>

                  <div className="h-px" style={{ backgroundColor: "var(--ss-hairline)" }} />

                  {/* 辅助功能与热键引擎状态行 */}
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        style={{
                          backgroundColor:
                            perms.hotkey_engine === "dual"
                              ? "var(--ss-success)"
                              : perms.hotkey_engine === "carbon"
                                ? "var(--ss-accent)"
                                : "var(--ss-warning)",
                        }}
                        className="h-2 w-2 shrink-0 rounded-full"
                      />
                      <div>
                        <div className="text-[11.5px] font-medium leading-tight">
                          热键与辅助功能 · {hotkeyLabel}
                        </div>
                        <div className="text-[10px]" style={{ color: "var(--ss-ink-muted)" }}>
                          {perms.accessibility_or_input
                            ? "双引擎均在线，远控切回防抢占已启用"
                            : "系统热键已免授权可用；开启辅助可防远控抢键"}
                        </div>
                      </div>
                    </div>

                    {perms.accessibility_or_input ? (
                      <span
                        style={{
                          backgroundColor: "var(--ss-success-soft)",
                          color: "var(--ss-success)",
                        }}
                        className="shrink-0 rounded-md px-2 py-0.5 text-[10px] font-semibold"
                      >
                        已增强
                      </span>
                    ) : (
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          onClick={() => void openSystemPermissionSettings("accessibility")}
                          style={{
                            borderColor: "var(--ss-hairline-strong)",
                            color: "var(--ss-ink-secondary)",
                          }}
                          className="cursor-pointer rounded-md border px-2 py-1 text-[10.5px] font-medium hover:text-[var(--ss-ink)]"
                        >
                          开启增强
                        </button>
                        <button
                          type="button"
                          title="重载热键引擎"
                          onClick={() => void handleReinitHotkeys()}
                          style={{ borderColor: "var(--ss-hairline-strong)" }}
                          className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md border"
                        >
                          <RefreshCw className="h-2.5 w-2.5" />
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              </section>
            )}

            {/* 核心行为与快捷键分组卡片 */}
            <section
              style={{
                backgroundColor: "var(--ss-surface-elevated)",
                borderColor: "var(--ss-hairline)",
              }}
              className="divide-y rounded-xl border px-3"
            >
              <MiniRow label="截屏快捷键">
                <button
                  type="button"
                  onClick={() => setRecordingField("capture_shortcut")}
                  style={{
                    borderColor:
                      recordingField === "capture_shortcut"
                        ? "var(--ss-accent)"
                        : "var(--ss-hairline)",
                    backgroundColor:
                      recordingField === "capture_shortcut"
                        ? "var(--ss-accent-soft)"
                        : "transparent",
                  }}
                  className="cursor-pointer rounded-md border px-1.5 py-1 transition-colors hover:border-[var(--ss-hairline-strong)]"
                >
                  <KeycapSequence
                    text={displayShortcut(settings.capture_shortcut, isMac)}
                    recording={recordingField === "capture_shortcut"}
                  />
                </button>
              </MiniRow>

              {captureWarning && (
                <div
                  style={{ color: "var(--ss-warning)", borderColor: "var(--ss-hairline)" }}
                  className="flex items-center gap-1 py-1.5 text-[11px]"
                >
                  <AlertTriangle className="h-3 w-3 shrink-0" />
                  <span className="truncate">{captureWarning}</span>
                </div>
              )}

              <MiniRow label="呼出相架">
                <button
                  type="button"
                  onClick={() => setRecordingField("shelf_shortcut")}
                  style={{
                    borderColor:
                      recordingField === "shelf_shortcut"
                        ? "var(--ss-accent)"
                        : "var(--ss-hairline)",
                    backgroundColor:
                      recordingField === "shelf_shortcut"
                        ? "var(--ss-accent-soft)"
                        : "transparent",
                  }}
                  className="cursor-pointer rounded-md border px-1.5 py-1 transition-colors hover:border-[var(--ss-hairline-strong)]"
                >
                  <KeycapSequence
                    text={displayShortcut(settings.shelf_shortcut, isMac)}
                    recording={recordingField === "shelf_shortcut"}
                  />
                </button>
              </MiniRow>

              <MiniRow label="晾晒张数">
                <SegmentedControl
                  compact
                  options={SHELF_LIMIT_OPTIONS}
                  value={settings.shelf_limit}
                  onChange={(val) => void patchAndSave({ shelf_limit: val })}
                />
              </MiniRow>

              <MiniRow label="停靠屏幕">
                <StyledSelect
                  ariaLabel="选择停靠屏幕"
                  value={settings.dock_monitor_id ? String(settings.dock_monitor_id) : ""}
                  options={monitorOptions}
                  onChange={(val) => {
                    if (val === "") void patchAndSave({ clear_dock_monitor: true });
                    else void patchAndSave({ dock_monitor_id: Number(val) });
                  }}
                />
              </MiniRow>

              <MiniRow label="开机静默启动">
                <ToggleSwitch
                  ariaLabel="开机静默启动"
                  checked={settings.autostart}
                  onChange={(next) => void patchAndSave({ autostart: next })}
                />
              </MiniRow>
            </section>
          </>
        ) : syncStatus?.configured ? (
          <section
            style={{
              backgroundColor: "var(--ss-surface-elevated)",
              borderColor: "var(--ss-hairline)",
            }}
            className="divide-y rounded-xl border px-3.5"
          >
            <MiniRow label="连接状态">
              <span
                style={{
                  color: syncStatus.connected ? "var(--ss-success)" : "var(--ss-warning)",
                }}
                className="flex items-center gap-1.5 text-xs font-semibold"
              >
                <span
                  style={{
                    backgroundColor: syncStatus.connected
                      ? "var(--ss-success)"
                      : "var(--ss-warning)",
                  }}
                  className="h-2 w-2 rounded-full"
                />
                <span>{syncStatus.connected ? "双端在线互通" : "正在重连…"}</span>
              </span>
            </MiniRow>

            <MiniRow label="同步地址">
              <span
                className="ss-mono max-w-[215px] truncate text-[11px]"
                style={{ color: "var(--ss-ink-secondary)" }}
                title={syncStatus.server_url}
              >
                {syncStatus.server_url.replace(/^https?:\/\//, "")}
              </span>
            </MiniRow>

            <MiniRow label="同步队列">
              <span className="ss-mono text-[11px]">
                {syncStatus.pending_count === 0
                  ? "全部已同步"
                  : `${syncStatus.pending_count} 张待传`}
              </span>
            </MiniRow>

            {syncStatus.last_error && (
              <div
                style={{ color: "var(--ss-warning)", borderColor: "var(--ss-hairline)" }}
                className="py-2 text-[11px] leading-relaxed"
              >
                最近异常：{syncStatus.last_error}
              </div>
            )}

            <div className="flex items-center gap-2 py-3">
              <button
                type="button"
                onClick={() => void handleForceSync()}
                style={{
                  backgroundColor: "var(--ss-surface-subtle)",
                  borderColor: "var(--ss-hairline-strong)",
                  color: "var(--ss-ink)",
                }}
                className="flex h-8 flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-lg border text-xs font-medium hover:bg-[var(--ss-surface-hover)]"
              >
                <RefreshCw className="h-3.5 w-3.5" />
                <span>立即同步</span>
              </button>
              <button
                type="button"
                disabled={syncBusy}
                onClick={() => void handleDisconnect()}
                style={{
                  borderColor: "var(--ss-hairline-strong)",
                  color: "var(--ss-danger)",
                }}
                className="flex h-8 flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-lg border text-xs font-medium hover:bg-[var(--ss-danger-soft)] disabled:opacity-50"
              >
                <LogOut className="h-3.5 w-3.5" />
                <span>断开同步</span>
              </button>
            </div>
          </section>
        ) : (
          <form onSubmit={(e) => void handleConnect(e)} className="space-y-3">
            <section
              style={{
                backgroundColor: "var(--ss-surface-elevated)",
                borderColor: "var(--ss-hairline)",
              }}
              className="space-y-2.5 rounded-xl border p-3"
            >
              <MiniField label="自建服务器地址（录入同一 HTTPS 地址即刻双端互通）">
                <div className="flex items-center gap-1.5">
                  <input
                    type="url"
                    value={serverUrl}
                    onChange={(e) => {
                      setServerUrl(e.target.value);
                      setProbeResult(null);
                    }}
                    placeholder="https://sync.example.com/fc-secret"
                    style={{
                      backgroundColor: "var(--ss-surface-solid)",
                      borderColor: "var(--ss-hairline-strong)",
                      color: "var(--ss-ink)",
                    }}
                    className="h-8 flex-1 rounded-lg border px-2.5 text-xs outline-none focus:border-[var(--ss-accent)]"
                  />
                  <button
                    type="button"
                    disabled={probeBusy}
                    onClick={() => void handleProbeServer()}
                    style={{
                      backgroundColor: "var(--ss-surface-subtle)",
                      borderColor: "var(--ss-hairline-strong)",
                      color: "var(--ss-ink)",
                    }}
                    className="flex h-8 shrink-0 cursor-pointer items-center gap-1 rounded-lg border px-2.5 text-[11px] font-medium hover:bg-[var(--ss-surface-hover)] disabled:opacity-50"
                  >
                    <Radio className={`h-3 w-3 ${probeBusy ? "animate-pulse" : ""}`} />
                    <span>{probeBusy ? "探测中" : "检测"}</span>
                  </button>
                </div>
              </MiniField>

              {/* 连通性与证书指纹一键探测结果 */}
              {probeResult && (
                <div
                  style={{
                    backgroundColor: probeResult.reachable
                      ? "var(--ss-success-soft)"
                      : "var(--ss-danger-soft)",
                    borderColor: probeResult.reachable
                      ? "var(--ss-success)"
                      : "var(--ss-danger)",
                  }}
                  className="space-y-1.5 rounded-lg border px-2.5 py-2 text-[11px]"
                >
                  <div
                    className="flex items-center gap-1.5 font-medium"
                    style={{
                      color: probeResult.reachable ? "var(--ss-success)" : "var(--ss-danger)",
                    }}
                  >
                    {probeResult.reachable ? (
                      <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
                    ) : (
                      <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                    )}
                    <span>{probeResult.message}</span>
                  </div>
                  {probeResult.reachable && probeResult.cert_fingerprint && (
                    <div className="flex items-center justify-between gap-2 pt-0.5">
                      <span
                        className="ss-mono truncate text-[10px]"
                        style={{ color: "var(--ss-ink-secondary)" }}
                      >
                        {probeResult.cert_fingerprint}
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setCertFingerprint(probeResult.cert_fingerprint || "");
                          showToast("ok", "已填入该服务器自签证书指纹");
                        }}
                        style={{
                          backgroundColor: "var(--ss-accent)",
                          color: "var(--ss-accent-fg)",
                        }}
                        className="flex shrink-0 cursor-pointer items-center gap-1 rounded-md px-2 py-0.5 text-[10px] font-semibold"
                      >
                        <KeyRound className="h-2.5 w-2.5" />
                        <span>一键信任</span>
                      </button>
                    </div>
                  )}
                </div>
              )}

              <MiniField label="自签证书指纹（裸 IP 点上方「检测」一键填入，正式证书留空）">
                <input
                  type="text"
                  value={certFingerprint}
                  onChange={(e) => setCertFingerprint(e.target.value)}
                  placeholder="SHA-256 Fingerprint（正式 HTTPS 证书留空）"
                  style={{
                    backgroundColor: "var(--ss-surface-solid)",
                    borderColor: "var(--ss-hairline-strong)",
                    color: "var(--ss-ink)",
                  }}
                  className="ss-mono h-8 w-full rounded-lg border px-2.5 text-[10px] outline-none focus:border-[var(--ss-accent)]"
                />
              </MiniField>

              <p
                className="text-[10.5px] leading-relaxed"
                style={{ color: "var(--ss-ink-muted)" }}
              >
                免账号直连模式：公网部署建议在反代层配置随机长子路径（如{" "}
                <code className="ss-mono">/fc-随机串/</code>）或配合 Tailscale / 内网使用。
              </p>
            </section>

            <button
              type="submit"
              disabled={syncBusy}
              style={{
                backgroundColor: "var(--ss-accent)",
                color: "var(--ss-accent-fg)",
              }}
              className="h-9 w-full cursor-pointer rounded-xl text-xs font-semibold transition-all hover:brightness-110 active:scale-[0.98] disabled:opacity-50"
            >
              {syncBusy ? "连接中…" : "连接并开启 Mac / Windows 互通"}
            </button>

            {/* 可折叠的自建服务端极速部署指引 */}
            <div
              style={{
                backgroundColor: "var(--ss-surface-elevated)",
                borderColor: "var(--ss-hairline)",
              }}
              className="rounded-xl border px-3 py-2"
            >
              <button
                type="button"
                onClick={() => setShowDeployGuide((v) => !v)}
                className="flex w-full cursor-pointer items-center justify-between text-[11px] font-medium"
                style={{ color: "var(--ss-ink-secondary)" }}
              >
                <span>还没有部署服务端？查看自建 1 分钟部署步骤</span>
                <ChevronDown
                  className={`h-3.5 w-3.5 transition-transform ${showDeployGuide ? "rotate-180" : ""}`}
                />
              </button>
              {showDeployGuide && (
                <div
                  className="mt-2 space-y-1.5 border-t pt-2 text-[10.5px] leading-relaxed"
                  style={{ borderColor: "var(--ss-hairline)", color: "var(--ss-ink-muted)" }}
                >
                  <div>
                    1. 进入仓库 <code className="ss-mono">apps/server</code>，一条命令拉起免账号服务端：
                  </div>
                  <div
                    style={{
                      backgroundColor: "var(--ss-surface-solid)",
                      borderColor: "var(--ss-hairline-strong)",
                    }}
                    className="flex items-center justify-between gap-2 rounded-lg border px-2 py-1.5"
                  >
                    <code className="ss-mono truncate text-[10px]" style={{ color: "var(--ss-ink)" }}>
                      docker compose up -d --build
                    </code>
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard?.writeText("docker compose up -d --build");
                        showToast("ok", "已复制部署命令");
                      }}
                      className="flex shrink-0 cursor-pointer items-center gap-0.5 text-[10px]"
                      style={{ color: "var(--ss-accent)" }}
                    >
                      <Copy className="h-2.5 w-2.5" />
                      <span>复制</span>
                    </button>
                  </div>
                  <div>
                    2. 裸 IP 模式放行 TCP <code className="ss-mono">8443</code>，填入{" "}
                    <code className="ss-mono">https://你的IP:8443</code> → 点「检测」→「一键信任」；
                  </div>
                  <div>
                    3. 已有 Nginx / Caddy 443 时，将容器映射至本机回环并挂在随机子路径（如{" "}
                    <code className="ss-mono">/fc-随机串/</code>）下反代即可。
                  </div>
                </div>
              )}
            </div>
          </form>
        )}
      </main>

      {/* 底部极轻 Toast */}
      {toast && (
        <div
          style={{
            backgroundColor:
              toast.kind === "err" ? "var(--ss-danger-soft)" : "var(--ss-accent-soft)",
            color: toast.kind === "err" ? "var(--ss-danger)" : "var(--ss-accent)",
            borderColor:
              toast.kind === "err" ? "var(--ss-danger)" : "var(--ss-accent)",
          }}
          className="animate-subbar-in absolute bottom-3 left-1/2 -translate-x-1/2 whitespace-nowrap rounded-full border px-3 py-1 text-[11px] font-medium backdrop-blur-md"
        >
          {toast.text}
        </div>
      )}
    </div>
  );
};

const TabPill: React.FC<{
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  dotColor?: string;
}> = ({ active, onClick, icon, label, dotColor }) => (
  <button
    type="button"
    onClick={onClick}
    style={
      active
        ? {
            backgroundColor: "var(--ss-surface-elevated)",
            color: "var(--ss-ink)",
            boxShadow: "0 1px 2px rgba(0,0,0,0.14)",
          }
        : { color: "var(--ss-ink-secondary)" }
    }
    className="flex cursor-pointer items-center gap-1.5 rounded-md px-2.5 py-1 text-[11.5px] font-medium transition-all hover:text-[var(--ss-ink)]"
  >
    {icon}
    <span>{label}</span>
    {dotColor && (
      <span style={{ backgroundColor: dotColor }} className="h-1.5 w-1.5 rounded-full" />
    )}
  </button>
);

const MiniRow: React.FC<{ label: string; children: React.ReactNode }> = ({ label, children }) => (
  <div
    style={{ borderColor: "var(--ss-hairline)" }}
    className="flex items-center justify-between gap-2 py-2.5"
  >
    <span className="font-medium" style={{ color: "var(--ss-ink)" }}>
      {label}
    </span>
    <div className="shrink-0">{children}</div>
  </div>
);

const MiniField: React.FC<{ label: string; children: React.ReactNode }> = ({ label, children }) => (
  <label className="block space-y-1">
    <span className="block text-[11px]" style={{ color: "var(--ss-ink-secondary)" }}>
      {label}
    </span>
    {children}
  </label>
);
