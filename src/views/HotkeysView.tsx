import { useEffect, useState } from "react";
import {
  detectHotkeyConflicts,
  formatHotkeyTokens,
  getDefaultHotkeys,
  normalizeAccelerator,
  recordHotkeyFromKeyEvent,
} from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type { AppConfig, HotkeyActionKey, PlatformOs } from "../types/ipc";
import { AlertIcon, RefreshIcon } from "../components/Icons";

interface HotkeysViewProps {
  config: AppConfig;
  platform: PlatformOs;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onNotify: (message: string) => void;
}

interface HotkeyRowDef {
  key: HotkeyActionKey;
  labelKey: TranslationKey;
  descKey: TranslationKey;
}

const HOTKEY_ROWS: ReadonlyArray<HotkeyRowDef> = [
  {
    key: "capture_region",
    labelKey: "hotkeys.captureRegion",
    descKey: "hotkeys.captureRegionDesc",
  },
  {
    key: "capture_last_region",
    labelKey: "hotkeys.captureLastRegion",
    descKey: "hotkeys.captureLastRegionDesc",
  },
  {
    key: "pin_clipboard",
    labelKey: "hotkeys.pinClipboard",
    descKey: "hotkeys.pinClipboardDesc",
  },
  {
    key: "toggle_pins_clickthrough",
    labelKey: "hotkeys.toggleClickthrough",
    descKey: "hotkeys.toggleClickthroughDesc",
  },
  {
    key: "scroll_capture",
    labelKey: "hotkeys.scrollCapture",
    descKey: "hotkeys.scrollCaptureDesc",
  },
  {
    key: "record_screen",
    labelKey: "hotkeys.recordScreen",
    descKey: "hotkeys.recordScreenDesc",
  },
];

export function HotkeysView({
  config,
  platform,
  t,
  onUpdateConfig,
  onNotify,
}: HotkeysViewProps) {
  const [recordingKey, setRecordingKey] = useState<HotkeyActionKey | null>(null);
  const conflicts = detectHotkeyConflicts(config.hotkeys);
  const hasConflicts = Object.keys(conflicts).length > 0;
  const defaults = getDefaultHotkeys(platform);

  useEffect(() => {
    if (!recordingKey) {
      return;
    }

    const handleKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();

      const result = recordHotkeyFromKeyEvent(event);
      if (result.action === "cancel") {
        setRecordingKey(null);
        return;
      }
      if (result.action === "clear") {
        onUpdateConfig((prev) => ({
          ...prev,
          hotkeys: {
            ...prev.hotkeys,
            [recordingKey]: "",
          },
        }));
        setRecordingKey(null);
        return;
      }
      if (result.action === "commit" && result.accelerator) {
        const nextAccel = result.accelerator;
        onUpdateConfig((prev) => ({
          ...prev,
          hotkeys: {
            ...prev.hotkeys,
            [recordingKey]: nextAccel,
          },
        }));
        setRecordingKey(null);
      }
    };

    window.addEventListener("keydown", handleKeyDown, { capture: true });
    return () => {
      window.removeEventListener("keydown", handleKeyDown, { capture: true });
    };
  }, [recordingKey, onUpdateConfig]);

  const handleResetAll = () => {
    setRecordingKey(null);
    onUpdateConfig((prev) => ({
      ...prev,
      hotkeys: getDefaultHotkeys(platform),
    }));
    onNotify(t("hotkeys.resetDone"));
  };

  const handleResetSingle = (key: HotkeyActionKey) => {
    if (recordingKey === key) {
      setRecordingKey(null);
    }
    onUpdateConfig((prev) => ({
      ...prev,
      hotkeys: {
        ...prev.hotkeys,
        [key]: defaults[key],
      },
    }));
  };

  return (
    <div className="pane-container">
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("hotkeys.title")}
          </h1>
          <p className="pane-desc">{t("hotkeys.desc")}</p>
        </div>
        <div className="pane-header-actions">
          <button type="button" className="btn" onClick={handleResetAll}>
            <RefreshIcon size={14} />
            <span>{t("hotkeys.resetAll")}</span>
          </button>
        </div>
      </div>

      {hasConflicts ? (
        <div className="info-banner danger" role="alert">
          <div className="info-banner-body">
            <span className="info-banner-icon">
              <AlertIcon size={16} />
            </span>
            <div className="info-banner-title">{t("hotkeys.conflictBanner")}</div>
          </div>
        </div>
      ) : null}

      <div className="setting-card">
        {HOTKEY_ROWS.map((row) => {
          const isRecording = recordingKey === row.key;
          const accel = config.hotkeys[row.key];
          const tokens = formatHotkeyTokens(accel, platform);
          const isConflicting = Boolean(conflicts[row.key]);
          const isDefault =
            normalizeAccelerator(accel) ===
            normalizeAccelerator(defaults[row.key]);
          const actionLabel = t(row.labelKey);

          return (
            <div key={row.key} className="setting-row">
              <div className="setting-row-text">
                <div className="setting-row-label">{actionLabel}</div>
                <div className="setting-row-desc">
                  {isConflicting ? t("hotkeys.conflictHint") : t(row.descKey)}
                </div>
              </div>
              <div className="setting-row-control">
                <button
                  type="button"
                  className={`hotkey-recorder-btn${isRecording ? " recording" : ""}${isConflicting ? " conflict" : ""}`}
                  aria-label={`${actionLabel} - ${isRecording ? t("hotkeys.cancel") : t("hotkeys.edit")}`}
                  aria-pressed={isRecording}
                  onClick={() =>
                    setRecordingKey((current) =>
                      current === row.key ? null : row.key,
                    )
                  }
                >
                  {isRecording ? (
                    <span>{t("hotkeys.recordingPrompt")}</span>
                  ) : tokens.length > 0 ? (
                    <span className="hotkey-caps">
                      {tokens.map((tok, index) => (
                        <kbd key={`${tok}-${index}`} className="kbd-cap">
                          {tok}
                        </kbd>
                      ))}
                    </span>
                  ) : (
                    <span>{t("hotkeys.unassigned")}</span>
                  )}
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  disabled={isDefault}
                  aria-label={`${t("hotkeys.resetSingle")} ${actionLabel}`}
                  onClick={() => handleResetSingle(row.key)}
                >
                  {t("hotkeys.resetSingle")}
                </button>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
