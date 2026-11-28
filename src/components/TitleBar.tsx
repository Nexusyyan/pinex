import type { MouseEvent } from "react";
import type { TranslationKey } from "../lib/i18n";
import { bytesToMbNumber, formatMegabytes } from "../lib/format";
import {
  minimizeSettingsWindow,
  startSettingsWindowDrag,
  toggleMaximizeSettingsWindow,
} from "../lib/ipc";
import type { MemorySnapshot, PlatformOs, ResolvedLocale, ResolvedTheme } from "../types/ipc";
import {
  BrandLogo,
  CloseGlyph,
  CropPinIcon,
  GlobeIcon,
  MaximizeGlyph,
  MinimizeGlyph,
  MoonIcon,
  PinIcon,
  SunIcon,
} from "./Icons";

interface TitleBarProps {
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  platform: PlatformOs;
  theme: ResolvedTheme;
  locale: ResolvedLocale;
  memory: MemorySnapshot | null;
  onQuickCapture: () => void;
  onQuickPin: () => void;
  onOpenMemoryTab: () => void;
  onToggleTheme: () => void;
  onToggleLocale: () => void;
  onCloseWindow: () => void;
}

export function TitleBar({
  t,
  platform,
  theme,
  locale,
  memory,
  onQuickCapture,
  onQuickPin,
  onOpenMemoryTab,
  onToggleTheme,
  onToggleLocale,
  onCloseWindow,
}: TitleBarProps) {
  const rssBytes = memory?.rss_bytes ?? 0;
  const rssMb = bytesToMbNumber(rssBytes);
  const rssText = memory ? formatMegabytes(rssBytes) : "-- MB";

  const handleDragMouseDown = (event: MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    const target = event.target as HTMLElement | null;
    if (target?.closest("button, input, a")) {
      return;
    }
    void startSettingsWindowDrag();
  };

  return (
    <header
      className="app-titlebar"
      data-tauri-drag-region=""
      onMouseDown={handleDragMouseDown}
    >
      <div className="tb-brand">
        <span className="tb-logo-tile">
          <BrandLogo size={15} />
        </span>
        <span className="tb-title-group">
          <span className="tb-app-name">{t("app.name")}</span>
          <span className="tb-app-sub">{t("app.subtitle")}</span>
        </span>
      </div>

      <button
        type="button"
        className="tb-rss-pill tabular"
        onClick={onOpenMemoryTab}
      >
        <span
          className={`tb-rss-dot${rssMb >= 35 ? " warn" : ""}`}
          aria-hidden="true"
        />
        <span>{t("titlebar.rssLabel", { mb: rssText })}</span>
      </button>

      <div className="tb-spacer" data-tauri-drag-region="" />

      <div className="tb-actions">
        <button
          type="button"
          className="tb-action-btn"
          onClick={onQuickCapture}
          aria-label={t("titlebar.capture")}
        >
          <CropPinIcon size={14} />
          <span className="tb-btn-label">{t("titlebar.capture")}</span>
        </button>

        <button
          type="button"
          className="tb-action-btn"
          onClick={onQuickPin}
          aria-label={t("titlebar.pinClipboard")}
        >
          <PinIcon size={14} />
          <span className="tb-btn-label">{t("titlebar.pinClipboard")}</span>
        </button>

        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleLocale}
          aria-label={t("titlebar.localeToggle")}
          title={t("titlebar.localeToggle")}
        >
          <GlobeIcon size={15} />
          <span className="tb-btn-label">{locale === "zh-CN" ? "ZH" : "EN"}</span>
        </button>

        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleTheme}
          aria-label={t("titlebar.themeToggle")}
          title={t("titlebar.themeToggle")}
        >
          {theme === "dark" ? <SunIcon size={15} /> : <MoonIcon size={15} />}
        </button>
      </div>

      {platform === "windows" ? (
        <div className="win-caption-controls">
          <button
            type="button"
            className="win-caption-btn"
            aria-label={t("titlebar.minimize")}
            onClick={() => void minimizeSettingsWindow()}
          >
            <MinimizeGlyph />
          </button>
          <button
            type="button"
            className="win-caption-btn"
            aria-label={t("titlebar.maximize")}
            onClick={() => void toggleMaximizeSettingsWindow()}
          >
            <MaximizeGlyph />
          </button>
          <button
            type="button"
            className="win-caption-btn win-caption-close"
            aria-label={t("titlebar.close")}
            onClick={onCloseWindow}
          >
            <CloseGlyph />
          </button>
        </div>
      ) : null}
    </header>
  );
}
