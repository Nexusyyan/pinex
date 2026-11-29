import { formatDurationSeconds } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type { AppConfig, PlatformOs, RecordFormat } from "../types/ipc";
import {
  FluentSlider,
  PaneHeader,
  SegmentedControl,
  SettingRow,
  SpecStrip,
} from "../components/Controls";
import { InfoIcon } from "../components/Icons";

interface RecordingViewProps {
  config: AppConfig;
  platform: PlatformOs;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
}

export function RecordingView({
  config,
  platform,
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
      <PaneHeader
        title={t("recording.title")}
        description={t("recording.desc")}
        hideTitle={platform === "macos"}
      />

      <SpecStrip
        items={[
          t("recording.specRing"),
          t("recording.specResidual"),
          t("recording.specLicense"),
        ]}
      />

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

          <div className="card-footnote">
            <InfoIcon size={14} className="card-footnote-icon" />
            <span>
              <strong>{t("recording.ringTitle")}: </strong>
              {t("recording.ringDesc")}
            </span>
          </div>
        </div>
      </section>
    </div>
  );
}
