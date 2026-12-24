import { useCallback, useEffect, useMemo, useState } from "react";
import {
  formatHotkeyKeycaps,
  formatMegabytes,
  resolveEffectiveLocale,
  resolveEffectiveTheme,
  resolveQueryOverrides,
} from "../lib/format";
import { createTranslator } from "../lib/i18n";
import {
  closeAllPins,
  getConfig,
  getTrayStatus,
  hideTrayPopup,
  openSettingsSection,
  quitApp,
  requestPermission,
  saveConfig,
  toggleAllPinsClickthrough,
  toggleRecording,
  triggerCapture,
  triggerPinClipboard,
  triggerScrollCapture,
} from "../lib/ipc";
import type {
  AppConfig,
  PlatformOs,
  ResolvedLocale,
  ResolvedTheme,
  TrayStatusDto,
} from "../types/ipc";
import { BrandLogo } from "./BrandLogo";
import {
  ActivityMemoryIcon,
  ClickThroughIcon,
  CropPinIcon,
  ExternalLinkIcon,
  MoonIcon,
  PinIcon,
  PowerIcon,
  ScrollCaptureIcon,
  ShieldIcon,
  SlidersIcon,
  SunIcon,
  TrashIcon,
  VideoRecordIcon,
} from "./Icons";

function readSystemDark(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function TrayPopup() {
  const queryOverrides = useMemo(
    () =>
      resolveQueryOverrides(
        typeof window !== "undefined" ? window.location.search : "",
      ),
    [],
  );

  const [config, setConfig] = useState<AppConfig | null>(null);
  const [status, setStatus] = useState<TrayStatusDto | null>(null);
  const [systemDark, setSystemDark] = useState<boolean>(readSystemDark);
  const [manualTheme, setManualTheme] = useState<ResolvedTheme | undefined>(
    queryOverrides.theme,
  );
  const [manualLocale, setManualLocale] = useState<ResolvedLocale | undefined>(
    queryOverrides.locale,
  );

  const platform: PlatformOs =
    queryOverrides.platform ?? status?.platform.os ?? "macos";

  const theme: ResolvedTheme = resolveEffectiveTheme(
    config?.theme ?? "system",
    systemDark,
    manualTheme,
  );

  const locale: ResolvedLocale = resolveEffectiveLocale(
    config?.language ?? "auto",
    typeof navigator !== "undefined" ? navigator.language : "en",
    manualLocale,
  );

  const t = useMemo(() => createTranslator(locale), [locale]);

  const refresh = useCallback(async () => {
    try {
      const [trayStat, cfg] = await Promise.all([
        getTrayStatus(),
        getConfig(queryOverrides.platform),
      ]);
      setStatus(trayStat);
      setConfig(cfg);
    } catch {
      // Keep last known snapshot when daemon is busy.
    }
  }, [queryOverrides.platform]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme", theme);
    root.setAttribute("data-platform", platform);
    root.setAttribute("data-view", "tray");
    root.lang = locale;
    root.classList.toggle("dark", theme === "dark");
  }, [theme, platform, locale]);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) {
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        void hideTrayPopup();
        return;
      }
      if (platform === "macos" && event.metaKey && !event.ctrlKey && !event.altKey) {
        const key = event.key.toLowerCase();
        if (key === "q") {
          event.preventDefault();
          void quitApp();
        } else if (key === "w") {
          event.preventDefault();
          void hideTrayPopup();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [platform]);

  const rssBytes = status?.memory.rss_bytes ?? 0;
  const rssMbText = formatMegabytes(rssBytes);
  const rssOverBudget = rssBytes >= 20 * 1024 * 1024;
  const activePins = status?.memory.active_pins ?? 0;
  const isRecording = status?.recording ?? false;
  const needsMacPermission =
    platform === "macos" && status !== null && !status.permissions.screen_recording;

  const statusTone = needsMacPermission
    ? "warn"
    : isRecording
      ? "danger"
      : rssOverBudget
        ? "warn"
        : "ok";
  const statusLabel = needsMacPermission
    ? t("tray.statusPermNeeded")
    : isRecording
      ? t("tray.statusRecording")
      : t("tray.statusReady");

  const pinsSummary =
    activePins === 0
      ? t("tray.pinsZero")
      : activePins === 1
        ? t("tray.pinsOne")
        : t("tray.pinsCount", { count: activePins });

  const captureKeys = config
    ? formatHotkeyKeycaps(config.hotkeys.capture_region, platform)
    : [];
  const pinKeys = config
    ? formatHotkeyKeycaps(config.hotkeys.pin_clipboard, platform)
    : [];
  const scrollKeys = config
    ? formatHotkeyKeycaps(config.hotkeys.scroll_capture, platform)
    : [];
  const recordKeys = config
    ? formatHotkeyKeycaps(config.hotkeys.record_screen, platform)
    : [];

  const handleToggleTheme = () => {
    const nextTheme: ResolvedTheme = theme === "dark" ? "light" : "dark";
    setManualTheme(nextTheme);
    if (config) {
      const nextCfg: AppConfig = { ...config, theme: nextTheme };
      setConfig(nextCfg);
      void saveConfig(nextCfg);
    }
  };

  const handleToggleLocale = () => {
    const nextLocale: ResolvedLocale = locale === "zh-CN" ? "en" : "zh-CN";
    setManualLocale(nextLocale);
    if (config) {
      const nextCfg: AppConfig = { ...config, language: nextLocale };
      setConfig(nextCfg);
      void saveConfig(nextCfg);
    }
  };

  const handleGrantScreenPermission = async () => {
    await requestPermission("screen_recording");
    await openSettingsSection("general", "permissions");
    await hideTrayPopup();
  };

  const handleToggleClickThrough = async () => {
    await toggleAllPinsClickthrough();
    await refresh();
  };

  const handleClearPins = async () => {
    await closeAllPins();
    await refresh();
  };

  return (
    <div className="tray-popover-root">
      <div className="tray-popover-card" role="dialog" aria-label={t("app.name")}>
        {/* Header */}
        <header className="tray-header">
          <div className="tray-brand">
            <BrandLogo size={28} variant="tile" className="tray-brand-logo" />
            <div className="tray-brand-text">
              <div className="tray-brand-row">
                <span className="tray-brand-name">{t("app.name")}</span>
                <span className={`tray-status-chip tone-${statusTone}`}>
                  <span className="tray-status-dot" />
                  <span>{statusLabel}</span>
                </span>
              </div>
              <span className="tray-brand-meta mono tabular">
                {rssMbText} {"\u00B7"} {t("tray.zeroWebviewHint")}
              </span>
            </div>
          </div>
          <button
            type="button"
            className="tb-btn tb-icon-btn"
            onClick={() => {
              void openSettingsSection("general").then(() => hideTrayPopup());
            }}
            aria-label={t("tray.openSettings")}
            title={t("tray.openSettings")}
          >
            <SlidersIcon size={15} />
          </button>
        </header>

        {/* Permission Onboarding Callout (macOS Screen Recording missing) */}
        {needsMacPermission ? (
          <div className="tray-perm-banner" role="alert">
            <div className="tray-perm-copy">
              <div className="tray-perm-title">
                <ShieldIcon size={14} />
                <span>{t("tray.permBannerTitle")}</span>
              </div>
              <p className="tray-perm-desc">{t("tray.permBannerDesc")}</p>
            </div>
            <button
              type="button"
              className="btn btn-primary btn-sm tray-perm-btn"
              onClick={() => void handleGrantScreenPermission()}
            >
              <span>{t("tray.permBannerAction")}</span>
              <ExternalLinkIcon size={12} />
            </button>
          </div>
        ) : null}

        {/* 2x2 Quick Action Grid */}
        <div className="tray-action-grid">
          <button
            type="button"
            className="tray-action-tile primary-tile"
            onClick={() => {
              void triggerCapture().finally(() => void hideTrayPopup());
            }}
          >
            <div className="tray-tile-top">
              <span className="tray-tile-icon emerald">
                <CropPinIcon size={16} />
              </span>
              {captureKeys.length > 0 ? (
                <span className="tray-kbd-row">
                  {captureKeys.map((k, idx) => (
                    <kbd key={`${k}-${idx}`} className="tray-kbd">
                      {k}
                    </kbd>
                  ))}
                </span>
              ) : null}
            </div>
            <span className="tray-tile-label">{t("tray.actionCapture")}</span>
          </button>

          <button
            type="button"
            className="tray-action-tile"
            onClick={() => {
              void triggerPinClipboard().finally(() => void hideTrayPopup());
            }}
          >
            <div className="tray-tile-top">
              <span className="tray-tile-icon">
                <PinIcon size={16} />
              </span>
              {pinKeys.length > 0 ? (
                <span className="tray-kbd-row">
                  {pinKeys.map((k, idx) => (
                    <kbd key={`${k}-${idx}`} className="tray-kbd">
                      {k}
                    </kbd>
                  ))}
                </span>
              ) : null}
            </div>
            <span className="tray-tile-label">{t("tray.actionPin")}</span>
          </button>

          <button
            type="button"
            className="tray-action-tile"
            onClick={() => {
              void triggerScrollCapture().finally(() => void hideTrayPopup());
            }}
          >
            <div className="tray-tile-top">
              <span className="tray-tile-icon">
                <ScrollCaptureIcon size={16} />
              </span>
              {scrollKeys.length > 0 ? (
                <span className="tray-kbd-row">
                  {scrollKeys.map((k, idx) => (
                    <kbd key={`${k}-${idx}`} className="tray-kbd">
                      {k}
                    </kbd>
                  ))}
                </span>
              ) : null}
            </div>
            <span className="tray-tile-label">{t("tray.actionScroll")}</span>
          </button>

          <button
            type="button"
            className={`tray-action-tile ${isRecording ? "recording-active" : ""}`}
            onClick={() => {
              void toggleRecording().finally(() => void hideTrayPopup());
            }}
          >
            <div className="tray-tile-top">
              <span className={`tray-tile-icon ${isRecording ? "danger" : ""}`}>
                <VideoRecordIcon size={16} />
              </span>
              {recordKeys.length > 0 ? (
                <span className="tray-kbd-row">
                  {recordKeys.map((k, idx) => (
                    <kbd key={`${k}-${idx}`} className="tray-kbd">
                      {k}
                    </kbd>
                  ))}
                </span>
              ) : null}
            </div>
            <span className="tray-tile-label">
              {isRecording ? t("tray.actionRecordStop") : t("tray.actionRecordStart")}
            </span>
          </button>
        </div>

        {/* Active Pins Quick Control Bar */}
        <div className="tray-pins-bar">
          <div className="tray-pins-info">
            <span
              className={`tray-pins-dot ${activePins > 0 ? "active" : ""}`}
              aria-hidden="true"
            />
            <span className="tray-pins-text">{pinsSummary}</span>
          </div>
          <div className="tray-pins-actions">
            <button
              type="button"
              className={`chip-btn compact ${status?.all_pins_click_through ? "is-selected" : ""}`}
              aria-pressed={Boolean(status?.all_pins_click_through)}
              disabled={activePins === 0}
              onClick={() => void handleToggleClickThrough()}
              title={t("tray.clickThrough")}
            >
              <ClickThroughIcon size={12} />
              <span>{t("tray.clickThrough")}</span>
            </button>
            <button
              type="button"
              className="chip-btn compact"
              disabled={activePins === 0}
              onClick={() => void handleClearPins()}
              title={t("tray.clearPins")}
            >
              <TrashIcon size={12} />
              <span>{t("tray.clearPins")}</span>
            </button>
          </div>
        </div>

        {/* Secondary Navigation Rows */}
        <div className="tray-nav-list">
          <button
            type="button"
            className="tray-nav-row"
            onClick={() => {
              void openSettingsSection("memory").then(() => hideTrayPopup());
            }}
          >
            <ActivityMemoryIcon size={15} />
            <span>{t("tray.openMemory")}</span>
            <span className="tray-nav-right mono tabular">{rssMbText}</span>
          </button>
          <button
            type="button"
            className="tray-nav-row"
            onClick={() => {
              void openSettingsSection("general").then(() => hideTrayPopup());
            }}
          >
            <SlidersIcon size={15} />
            <span>{t("tray.openSettings")}</span>
            {status?.available_update_version ? (
              <span className="tray-update-pill">
                {t("tray.updateBadge", { version: status.available_update_version })}
              </span>
            ) : (
              <span className="tray-nav-right">v{status?.platform.app_version ?? "0.1.10"}</span>
            )}
          </button>
        </div>

        {/* Footer Utility Controls */}
        <footer className="tray-footer">
          <div className="tray-footer-left">
            <button
              type="button"
              className="tray-util-btn"
              onClick={handleToggleLocale}
              aria-label={t("titlebar.localeToggle")}
            >
              {locale === "zh-CN" ? "ZH" : "EN"}
            </button>
            <button
              type="button"
              className="tray-util-btn"
              onClick={handleToggleTheme}
              aria-label={t("titlebar.themeToggle")}
            >
              {theme === "dark" ? <SunIcon size={13} /> : <MoonIcon size={13} />}
            </button>
          </div>
          <button
            type="button"
            className="tray-quit-btn"
            onClick={() => void quitApp()}
          >
            <PowerIcon size={13} />
            <span>{t("tray.quit")}</span>
          </button>
        </footer>
      </div>
    </div>
  );
}
