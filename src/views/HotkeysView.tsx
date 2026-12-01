import { useEffect, useState, type ReactNode } from "react";
import {
  detectHotkeyConflicts,
  formatHotkeyDisplay,
  formatHotkeyKeycaps,
  getDefaultHotkeys,
  normalizeAccelerator,
  recordHotkeyFromKeyEvent,
} from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  HotkeyActionKey,
  HotkeyConflictError,
  PlatformOs,
} from "../types/ipc";
import { PaneHeader } from "../components/Controls";
import {
  AlertIcon,
  ClickThroughIcon,
  CropPinIcon,
  PinIcon,
  RefreshIcon,
  RepeatIcon,
  ScrollCaptureIcon,
  VideoRecordIcon,
} from "../components/Icons";

interface HotkeysViewProps {
  config: AppConfig;
  platform: PlatformOs;
  hotkeyError?: HotkeyConflictError | null;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onNotify: (message: string) => void;
}

interface HotkeyRowDef {
  key: HotkeyActionKey;
  labelKey: TranslationKey;
  descKey: TranslationKey;
  icon: ReactNode;
}

const HOTKEY_ROWS: ReadonlyArray<HotkeyRowDef> = [
  {
    key: "capture_region",
    labelKey: "hotkeys.captureRegion",
    descKey: "hotkeys.captureRegionDesc",
    icon: <CropPinIcon size={15} />,
  },
  {
    key: "capture_last_region",
    labelKey: "hotkeys.captureLastRegion",
    descKey: "hotkeys.captureLastRegionDesc",
    icon: <RepeatIcon size={15} />,
  },
  {
    key: "pin_clipboard",
    labelKey: "hotkeys.pinClipboard",
    descKey: "hotkeys.pinClipboardDesc",
    icon: <PinIcon size={15} />,
  },
  {
    key: "toggle_pins_clickthrough",
    labelKey: "hotkeys.toggleClickthrough",
    descKey: "hotkeys.toggleClickthroughDesc",
    icon: <ClickThroughIcon size={15} />,
  },
  {
    key: "scroll_capture",
    labelKey: "hotkeys.scrollCapture",
    descKey: "hotkeys.scrollCaptureDesc",
    icon: <ScrollCaptureIcon size={15} />,
  },
  {
    key: "record_screen",
    labelKey: "hotkeys.recordScreen",
    descKey: "hotkeys.recordScreenDesc",
    icon: <VideoRecordIcon size={15} />,
  },
];

export function HotkeysView({
  config,
  platform,
  hotkeyError = null,
  t,
  onUpdateConfig,
}: HotkeysViewProps) {
  const [recordingKey, setRecordingKey] = useState<HotkeyActionKey | null>(null);
  const conflicts = detectHotkeyConflicts(config.hotkeys, platform);
  const hasConflicts = Object.keys(conflicts).length > 0;
  const defaults = getDefaultHotkeys(platform);

  const labelForAction = (key: HotkeyActionKey): string => {
    const def = HOTKEY_ROWS.find((row) => row.key === key);
    return def ? t(def.labelKey) : key;
  };

  const formatConflictBanner = (): string | null => {
    if (hotkeyError) {
      const action = labelForAction(hotkeyError.action);
      const shortcut =
        formatHotkeyDisplay(hotkeyError.accelerator, platform) ||
        hotkeyError.accelerator;
      if (hotkeyError.kind === "occupied") {
        return t("hotkeys.errorOccupiedBanner", { action, shortcut });
      }
      if (hotkeyError.kind === "duplicate" && hotkeyError.conflicting_action) {
        return t("hotkeys.errorDuplicateBanner", {
          action,
          shortcut,
          other: labelForAction(hotkeyError.conflicting_action),
        });
      }
      return t("hotkeys.errorInvalidBanner", { action, shortcut });
    }
    if (hasConflicts) {
      return t("hotkeys.conflictBanner");
    }
    return null;
  };

  const bannerMessage = formatConflictBanner();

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
      <PaneHeader
        title={t("hotkeys.title")}
        description={t("hotkeys.desc")}
        hideTitle={platform === "macos"}
        actions={
          <button type="button" className="btn btn-sm" onClick={handleResetAll}>
            <RefreshIcon size={13} />
            <span>{t("hotkeys.resetAll")}</span>
          </button>
        }
      />

      {bannerMessage ? (
        <div className="inline-alert danger" role="alert">
          <AlertIcon size={15} className="inline-alert-icon" />
          <span>{bannerMessage}</span>
        </div>
      ) : null}

      <div className="setting-card">
        {HOTKEY_ROWS.map((row) => {
          const isRecording = recordingKey === row.key;
          const accel = config.hotkeys[row.key];
          const keycaps = formatHotkeyKeycaps(accel, platform);
          const rowError = hotkeyError?.action === row.key ? hotkeyError : null;
          const isConflicting = Boolean(conflicts[row.key]) || Boolean(rowError);
          const isDefault =
            normalizeAccelerator(accel) ===
            normalizeAccelerator(defaults[row.key]);
          const actionLabel = t(row.labelKey);
          const rowErrorHint = rowError
            ? rowError.kind === "occupied"
              ? t("hotkeys.errorOccupiedHint", {
                  shortcut:
                    formatHotkeyDisplay(rowError.accelerator, platform) ||
                    rowError.accelerator,
                })
              : rowError.kind === "invalid"
                ? t("hotkeys.errorInvalidHint")
                : t("hotkeys.conflictHint")
            : t("hotkeys.conflictHint");

          return (
            <div key={row.key} className="setting-row">
              <div className="setting-row-lead">
                <span className="setting-row-icon" aria-hidden="true">
                  {row.icon}
                </span>
                <div className="setting-row-text">
                  <div className="setting-row-label">{actionLabel}</div>
                  <div
                    className={`setting-row-desc${isConflicting ? " text-danger" : ""}`}
                  >
                    {isConflicting ? rowErrorHint : t(row.descKey)}
                  </div>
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
                    <span className="hotkey-recording-state">
                      <span className="recording-pulse-dot" aria-hidden="true" />
                      <span>{t("hotkeys.recordingHint")}</span>
                    </span>
                  ) : keycaps.length > 0 ? (
                    <span className="hotkey-caps">
                      {keycaps.map((cap, index) => (
                        <kbd
                          key={`${cap}-${index}`}
                          className={`kbd-cap${platform === "macos" ? " mac-glyph" : ""}`}
                        >
                          {cap}
                        </kbd>
                      ))}
                    </span>
                  ) : (
                    <span className="hotkey-empty">{t("hotkeys.unassigned")}</span>
                  )}
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost hotkey-reset-btn"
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
