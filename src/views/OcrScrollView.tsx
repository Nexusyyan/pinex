import type { TranslationKey } from "../lib/i18n";
import type { AppConfig, PlatformOs, ScrollMode } from "../types/ipc";
import {
  FluentSlider,
  PaneHeader,
  SegmentedControl,
  SettingRow,
  SpecStrip,
  ToggleSwitch,
} from "../components/Controls";
import { CheckIcon, InfoIcon } from "../components/Icons";

interface OcrScrollViewProps {
  config: AppConfig;
  platform: PlatformOs;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
}

const OCR_LANGUAGE_CHOICES = [
  { code: "zh-Hans", label: "zh-Hans (Simplified Chinese)" },
  { code: "zh-Hant", label: "zh-Hant (Traditional Chinese)" },
  { code: "en-US", label: "en-US (English)" },
  { code: "ja-JP", label: "ja-JP (Japanese)" },
  { code: "ko-KR", label: "ko-KR (Korean)" },
] as const;

export function OcrScrollView({
  config,
  platform,
  t,
  onUpdateConfig,
}: OcrScrollViewProps) {
  const scrollOptions: ReadonlyArray<{ value: ScrollMode; label: string }> = [
    { value: "auto", label: t("ocrScroll.scrollAuto") },
    { value: "manual", label: t("ocrScroll.scrollManual") },
  ];

  const toggleLanguage = (code: string) => {
    onUpdateConfig((prev) => {
      const exists = prev.ocr.preferred_languages.includes(code);
      if (exists && prev.ocr.preferred_languages.length <= 1) {
        return prev;
      }
      const preferred_languages = exists
        ? prev.ocr.preferred_languages.filter((item) => item !== code)
        : [...prev.ocr.preferred_languages, code];

      return {
        ...prev,
        ocr: {
          ...prev.ocr,
          preferred_languages,
        },
      };
    });
  };

  return (
    <div className="pane-container">
      <PaneHeader
        title={t("ocrScroll.title")}
        description={t("ocrScroll.desc")}
        hideTitle={platform === "macos"}
      />

      <SpecStrip
        items={[
          t("ocrScroll.specEngine"),
          t("ocrScroll.specTtl", { ttl: config.ocr.worker_idle_ttl_secs }),
          t("ocrScroll.specSpill"),
        ]}
      />

      <section className="setting-section">
        <h2 className="section-heading">{t("ocrScroll.ocrGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("ocrScroll.languagesLabel")}
            description={t("ocrScroll.languagesDesc")}
            vertical
          >
            <div className="chip-group">
              {OCR_LANGUAGE_CHOICES.map((lang) => {
                const selected = config.ocr.preferred_languages.includes(lang.code);
                return (
                  <button
                    key={lang.code}
                    type="button"
                    className="chip-btn"
                    aria-pressed={selected}
                    onClick={() => toggleLanguage(lang.code)}
                  >
                    {selected ? <CheckIcon size={12} /> : null}
                    <span>{lang.label}</span>
                  </button>
                );
              })}
            </div>
          </SettingRow>

          <SettingRow
            label={t("ocrScroll.ttlLabel")}
            description={t("ocrScroll.ttlDesc")}
            control={
              <FluentSlider
                value={config.ocr.worker_idle_ttl_secs}
                min={5}
                max={60}
                step={5}
                valueText={`${config.ocr.worker_idle_ttl_secs}s`}
                ariaLabel={t("ocrScroll.ttlLabel")}
                onChange={(worker_idle_ttl_secs) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    ocr: { ...prev.ocr, worker_idle_ttl_secs },
                  }))
                }
              />
            }
          />

          <SettingRow
            label={t("ocrScroll.qrLabel")}
            description={t("ocrScroll.qrDesc")}
            control={
              <ToggleSwitch
                checked={config.ocr.detect_qr}
                ariaLabel={t("ocrScroll.qrLabel")}
                onChange={(detect_qr) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    ocr: { ...prev.ocr, detect_qr },
                  }))
                }
              />
            }
          />
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("ocrScroll.scrollGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("ocrScroll.scrollModeLabel")}
            description={t("ocrScroll.scrollModeDesc")}
            control={
              <SegmentedControl
                value={config.scroll.mode}
                options={scrollOptions}
                ariaLabel={t("ocrScroll.scrollModeLabel")}
                onChange={(mode) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    scroll: { ...prev.scroll, mode },
                  }))
                }
              />
            }
          />
          <div className="card-footnote">
            <InfoIcon size={14} className="card-footnote-icon" />
            <span>{t("ocrScroll.archNote")}</span>
          </div>
        </div>
      </section>
    </div>
  );
}
