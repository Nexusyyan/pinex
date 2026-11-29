import { formatDurationSeconds, formatMagnifierSample } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  MagnifierFormat,
  PinDoubleClickAction,
  PinScrollAction,
  PlatformOs,
} from "../types/ipc";
import {
  FluentSlider,
  PaneHeader,
  SegmentedControl,
  SettingRow,
  ToggleSwitch,
} from "../components/Controls";

interface CapturePinViewProps {
  config: AppConfig;
  platform: PlatformOs;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
}

export function CapturePinView({
  config,
  platform,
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

  const wheelLabel =
    config.pin.scroll_action === "zoom"
      ? t("capturePin.scrollZoom")
      : t("capturePin.scrollOpacity");
  const shadowLabel = config.pin.show_shadow
    ? t("capturePin.previewShadowOn")
    : t("capturePin.previewShadowOff");

  return (
    <div className="pane-container">
      <PaneHeader
        title={t("capturePin.title")}
        description={t("capturePin.desc")}
        hideTitle={platform === "macos"}
      />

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
              <div className="magnifier-control-group">
                <span className="color-sample-pill mono">
                  <span className="color-sample-swatch" aria-hidden="true" />
                  <span>{formatMagnifierSample(config.capture.magnifier_format)}</span>
                </span>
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
              </div>
            }
          />
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("capturePin.pinGroup")}</h2>
        <div className="setting-card">
          {/* Interactive Live Pin Preview Stage */}
          <div className="pin-preview-stage" aria-label={t("capturePin.previewTitle")}>
            <div className="pin-preview-backdrop" aria-hidden="true">
              <div className="pin-preview-bg-bar" />
              <div className="pin-preview-bg-line short" />
              <div className="pin-preview-bg-line" />
              <div className="pin-preview-bg-line medium" />
            </div>

            <div
              className={`pin-preview-window${config.pin.show_shadow ? " has-shadow" : ""}`}
              style={{ opacity: config.pin.default_opacity }}
            >
              <div className="pin-preview-win-head">
                <span className="pin-preview-emerald-pin" aria-hidden="true" />
                <span className="pin-preview-win-title">
                  {t("capturePin.previewPinTag")}
                </span>
                <span className="pin-preview-win-dim mono tabular">640x400</span>
              </div>
              <div className="pin-preview-win-body" aria-hidden="true">
                <div className="pin-preview-swatch-row">
                  <span className="pin-mini-dot emerald" />
                  <span className="pin-mini-code" />
                </div>
                <div className="pin-preview-swatch-row">
                  <span className="pin-mini-dot accent" />
                  <span className="pin-mini-code short" />
                </div>
              </div>
            </div>

            <div className="pin-preview-readout tabular">
              {t("capturePin.previewCaption", {
                opacity: opacityPercent,
                shadow: shadowLabel,
                wheel: wheelLabel,
              })}
            </div>
          </div>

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
