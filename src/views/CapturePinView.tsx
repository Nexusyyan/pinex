import { formatDurationSeconds } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  MagnifierFormat,
  PinDoubleClickAction,
  PinScrollAction,
} from "../types/ipc";
import {
  FluentSlider,
  SegmentedControl,
  SettingRow,
  ToggleSwitch,
} from "../components/Controls";

interface CapturePinViewProps {
  config: AppConfig;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
}

export function CapturePinView({
  config,
  t,
  onUpdateConfig,
}: CapturePinViewProps) {
  const magnifierOptions: ReadonlyArray<{ value: MagnifierFormat; label: string }> = [
    { value: "hex", label: "HEX" },
    { value: "rgb", label: "RGB" },
    { value: "hsl", label: "HSL" },
  ];

  const scrollActionOptions: ReadonlyArray<{ value: PinScrollAction; label: string }> = [
    { value: "zoom", label: t("capturePin.scrollZoom") },
    { value: "opacity", label: t("capturePin.scrollOpacity") },
  ];

  const doubleClickOptions: ReadonlyArray<{ value: PinDoubleClickAction; label: string }> = [
    { value: "close", label: t("capturePin.doubleClickClose") },
    { value: "collapse", label: t("capturePin.doubleClickCollapse") },
  ];

  const opacityPercent = Math.round(config.pin.default_opacity * 100);
  const idleCompressLabel =
    config.pin.compress_idle_after_secs === 0
      ? t("capturePin.idleCompressOff")
      : formatDurationSeconds(config.pin.compress_idle_after_secs);

  return (
    <div className="pane-container">
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("capturePin.title")}
          </h1>
          <p className="pane-desc">{t("capturePin.desc")}</p>
        </div>
      </div>

      <section className="setting-section">
        <h2 className="section-heading">{t("capturePin.captureGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("capturePin.windowSnapLabel")}
            description={t("capturePin.windowSnapDesc")}
            control={
              <ToggleSwitch
                checked={config.capture.window_snap}
                ariaLabel={t("capturePin.windowSnapLabel")}
                onChange={(window_snap) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    capture: { ...prev.capture, window_snap },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.elementSnapLabel")}
            description={t("capturePin.elementSnapDesc")}
            control={
              <ToggleSwitch
                checked={config.capture.element_snap}
                ariaLabel={t("capturePin.elementSnapLabel")}
                onChange={(element_snap) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    capture: { ...prev.capture, element_snap },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.copyOnFinishLabel")}
            description={t("capturePin.copyOnFinishDesc")}
            control={
              <ToggleSwitch
                checked={config.capture.copy_on_finish}
                ariaLabel={t("capturePin.copyOnFinishLabel")}
                onChange={(copy_on_finish) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    capture: { ...prev.capture, copy_on_finish },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.magnifierFormatLabel")}
            description={t("capturePin.magnifierFormatDesc")}
            control={
              <SegmentedControl
                value={config.capture.magnifier_format}
                options={magnifierOptions}
                ariaLabel={t("capturePin.magnifierFormatLabel")}
                onChange={(magnifier_format) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    capture: { ...prev.capture, magnifier_format },
                  }))
                }
              />
            }
          />
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("capturePin.pinGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("capturePin.opacityLabel")}
            description={t("capturePin.opacityDesc")}
            control={
              <FluentSlider
                value={opacityPercent}
                min={20}
                max={100}
                step={5}
                valueText={`${opacityPercent}%`}
                ariaLabel={t("capturePin.opacityLabel")}
                onChange={(pct) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    pin: {
                      ...prev.pin,
                      default_opacity: Math.round(pct) / 100,
                    },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.scrollActionLabel")}
            description={t("capturePin.scrollActionDesc")}
            control={
              <SegmentedControl
                value={config.pin.scroll_action}
                options={scrollActionOptions}
                ariaLabel={t("capturePin.scrollActionLabel")}
                onChange={(scroll_action) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    pin: { ...prev.pin, scroll_action },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.doubleClickLabel")}
            description={t("capturePin.doubleClickDesc")}
            control={
              <SegmentedControl
                value={config.pin.double_click_action}
                options={doubleClickOptions}
                ariaLabel={t("capturePin.doubleClickLabel")}
                onChange={(double_click_action) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    pin: { ...prev.pin, double_click_action },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.shadowLabel")}
            description={t("capturePin.shadowDesc")}
            control={
              <ToggleSwitch
                checked={config.pin.show_shadow}
                ariaLabel={t("capturePin.shadowLabel")}
                onChange={(show_shadow) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    pin: { ...prev.pin, show_shadow },
                  }))
                }
              />
            }
          />
          <SettingRow
            label={t("capturePin.idleCompressLabel")}
            description={t("capturePin.idleCompressDesc")}
            control={
              <FluentSlider
                value={config.pin.compress_idle_after_secs}
                min={0}
                max={600}
                step={30}
                valueText={idleCompressLabel}
                ariaLabel={t("capturePin.idleCompressLabel")}
                onChange={(compress_idle_after_secs) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    pin: { ...prev.pin, compress_idle_after_secs },
                  }))
                }
              />
            }
          />
        </div>
      </section>
    </div>
  );
}
