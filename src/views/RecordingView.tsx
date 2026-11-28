import { formatDurationSeconds } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type { AppConfig, RecordFormat } from "../types/ipc";
import {
  FluentSlider,
  SegmentedControl,
  SettingRow,
} from "../components/Controls";
import { InfoIcon } from "../components/Icons";

interface RecordingViewProps {
  config: AppConfig;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
}

export function RecordingView({
  config,
  t,
  onUpdateConfig,
}: RecordingViewProps) {
  const formatOptions: ReadonlyArray<{ value: RecordFormat; label: string }> = [
    { value: "mp4", label: t("recording.formatMp4") },
    { value: "gif", label: t("recording.formatGif") },
  ];

  const fpsOptions: ReadonlyArray<{ value: number; label: string }> = [
    { value: 15, label: "15 FPS" },
    { value: 30, label: "30 FPS" },
    { value: 60, label: "60 FPS" },
  ];

  return (
    <div className="pane-container">
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("recording.title")}
          </h1>
          <p className="pane-desc">{t("recording.desc")}</p>
        </div>
      </div>

      <section className="setting-section">
        <h2 className="section-heading">{t("recording.settingsGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("recording.formatLabel")}
            description={t("recording.formatDesc")}
            control={
              <SegmentedControl
                value={config.record.format}
                options={formatOptions}
                ariaLabel={t("recording.formatLabel")}
                onChange={(format) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    record: { ...prev.record, format },
                  }))
                }
              />
            }
          />

          <SettingRow
            label={t("recording.fpsLabel")}
            description={t("recording.fpsDesc")}
            control={
              <SegmentedControl
                value={config.record.fps}
                options={fpsOptions}
                ariaLabel={t("recording.fpsLabel")}
                onChange={(fps) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    record: { ...prev.record, fps },
                  }))
                }
              />
            }
          />

          <SettingRow
            label={t("recording.maxDurationLabel")}
            description={t("recording.maxDurationDesc")}
            control={
              <FluentSlider
                value={config.record.max_duration_secs}
                min={30}
                max={600}
                step={30}
                valueText={formatDurationSeconds(config.record.max_duration_secs)}
                ariaLabel={t("recording.maxDurationLabel")}
                onChange={(max_duration_secs) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    record: { ...prev.record, max_duration_secs },
                  }))
                }
              />
            }
          />
        </div>
      </section>

      <section className="setting-section">
        <div className="info-banner">
          <div className="info-banner-body">
            <span className="info-banner-icon">
              <InfoIcon size={16} />
            </span>
            <div style={{ flex: 1, minWidth: 0 }}>
              <div className="info-banner-title">{t("recording.ringTitle")}</div>
              <div className="info-banner-desc">{t("recording.ringDesc")}</div>
              <div className="ring-metrics">
                <div className="ring-metric-box">
                  <span className="ring-metric-lbl">
                    {t("recording.ringMetricBuffer")}
                  </span>
                  <span className="ring-metric-val tabular">
                    {t("recording.ringMetricBufferVal")}
                  </span>
                </div>
                <div className="ring-metric-box">
                  <span className="ring-metric-lbl">
                    {t("recording.ringMetricResidual")}
                  </span>
                  <span className="ring-metric-val tabular">
                    {t("recording.ringMetricResidualVal")}
                  </span>
                </div>
                <div className="ring-metric-box">
                  <span className="ring-metric-lbl">
                    {t("recording.ringMetricLicense")}
                  </span>
                  <span className="ring-metric-val">
                    {t("recording.ringMetricLicenseVal")}
                  </span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
