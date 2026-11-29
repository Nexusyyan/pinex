import type { MouseEvent } from "react";
import type { TranslationKey } from "../lib/i18n";
import {
  minimizeSettingsWindow,
  startSettingsWindowDrag,
  toggleMaximizeSettingsWindow,
} from "../lib/ipc";
import type { PlatformOs, ResolvedLocale, ResolvedTheme } from "../types/ipc";
import { BrandLogo } from "./BrandLogo";
import {
  CloseGlyph,
  CropPinIcon,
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
  activeTabTitle: string;
  renderHeading: boolean;
  onQuickCapture: () => void;
  onQuickPin: () => void;
  onToggleTheme: () => void;
  onToggleLocale: () => void;
  onCloseWindow: () => void;
}

export function TitleBar({
  t,
  platform,
  theme,
  locale,
  activeTabTitle,
  renderHeading,
  onQuickCapture,
  onQuickPin,
  onToggleTheme,
  onToggleLocale,
  onCloseWindow,
}: TitleBarProps) {
  const isMac = platform === "macos";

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
      {isMac ? (
        <div className="macos-toolbar-lead" data-tauri-drag-region="">
          {renderHeading ? (
            <h1 id="main-content-heading" tabIndex={-1} className="macos-toolbar-title">
              {activeTabTitle}
            </h1>
          ) : (
            <span className="macos-toolbar-title">{activeTabTitle}</span>
          )}
        </div>
      ) : (
        <div className="tb-brand">
          <BrandLogo size={18} variant="tile" className="tb-logo-svg" />
          <span className="tb-app-name">{t("app.name")}</span>
        </div>
      )}

      <div className="tb-spacer" data-tauri-drag-region="" />

      <div className="tb-actions">
        <button
          type="button"
          className={isMac ? "tb-icon-btn" : "tb-subtle-btn"}
          onClick={onQuickCapture}
          aria-label={t("titlebar.capture")}
          title={t("titlebar.capture")}
        >
          <CropPinIcon size={15} />
          {!isMac ? <span className="tb-btn-label">{t("titlebar.capture")}</span> : null}
        </button>

        <button
          type="button"
          className={isMac ? "tb-icon-btn" : "tb-subtle-btn"}
          onClick={onQuickPin}
          aria-label={t("titlebar.pinClipboard")}
          title={t("titlebar.pinClipboard")}
        >
          <PinIcon size={15} />
          {!isMac ? (
            <span className="tb-btn-label">{t("titlebar.pinClipboard")}</span>
          ) : null}
        </button>

        <span className="tb-divider" aria-hidden="true" />

        <button
          type="button"
          className="tb-locale-pill"
          onClick={onToggleLocale}
          aria-label={t("titlebar.localeToggle")}
          title={t("titlebar.localeToggle")}
        >
          <span>{locale === "zh-CN" ? "ZH" : "EN"}</span>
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

      {!isMac ? (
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
