import { formatBytes } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  OcrEnginePref,
  OcrModelStatusDto,
  PlatformOs,
  ScrollMode,
} from "../types/ipc";
import {
  FluentSlider,
  PaneHeader,
  SegmentedControl,
  SettingRow,
  SpecStrip,
  StatusBadge,
  ToggleSwitch,
} from "../components/Controls";
import {
  CheckIcon,
  DownloadUpdateIcon,
  InfoIcon,
  RefreshIcon,
  TrashIcon,
} from "../components/Icons";

interface OcrScrollViewProps {
  config: AppConfig;
  platform: PlatformOs;
  ocrModelStatus: OcrModelStatusDto | null;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onDownloadOcrModels: () => void;
  onRemoveOcrModels: () => void;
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
  ocrModelStatus,
  t,
  onUpdateConfig,
  onDownloadOcrModels,
  onRemoveOcrModels,
}: OcrScrollViewProps) {
  const showEnhancedPack =
    platform === "windows" || Boolean(ocrModelStatus?.supported);

  const engineOptions: ReadonlyArray<{ value: OcrEnginePref; label: string }> = [
    { value: "auto", label: t("ocrScroll.engineAuto") },
    { value: "native", label: t("ocrScroll.engineNative") },
    { value: "ppocr_v5", label: t("ocrScroll.enginePpOcrV5") },
  ];

  const scrollOptions: ReadonlyArray<{ value: ScrollMode; label: string }> = [
    { value: "auto", label: t("ocrScroll.scrollAuto") },
    { value: "manual", label: t("ocrScroll.scrollManual") },
  ];

  const modelPhase = ocrModelStatus?.phase ?? "not_installed";
  const isDownloadingModel = modelPhase === "downloading";
  const isModelInstalled = Boolean(ocrModelStatus?.installed);
  const downloadPercent =
    ocrModelStatus?.total_bytes && ocrModelStatus.total_bytes > 0
      ? Math.min(
          100,
          Math.round(
            (ocrModelStatus.downloaded_bytes / ocrModelStatus.total_bytes) * 100,
          ),
        )
      : null;

  const modelBadge = (() => {
    switch (modelPhase) {
      case "installed":
        return {
          tone: "ok" as const,
          label: t("ocrScroll.modelStatusInstalled", {
            size: formatBytes(ocrModelStatus?.installed_bytes ?? 0),
          }),
        };
      case "downloading":
        return {
          tone: "neutral" as const,
          label:
            downloadPercent !== null
              ? t("ocrScroll.modelStatusDownloading", { percent: downloadPercent })
              : t("ocrScroll.modelStatusDownloadingIndet"),
        };
      case "error":
        return {
          tone: "warn" as const,
          label: t("ocrScroll.modelStatusError"),
        };
      case "not_installed":
      default:
        return {
          tone: "neutral" as const,
          label: t("ocrScroll.modelStatusNotInstalled"),
        };
    }
  })();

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
          showEnhancedPack
            ? t("ocrScroll.specEngineWindows")
            : t("ocrScroll.specEngineMacos"),
          t("ocrScroll.specTtl", { ttl: config.ocr.worker_idle_ttl_secs }),
          t("ocrScroll.specSpill"),
        ]}
      />

      <section className="setting-section">
        <h2 className="section-heading">{t("ocrScroll.ocrGroup")}</h2>
        <div className="setting-card">
          {showEnhancedPack ? (
            <>
              <SettingRow
                label={t("ocrScroll.engineLabel")}
                description={t("ocrScroll.engineDesc")}
                control={
                  <SegmentedControl
                    value={config.ocr.engine}
                    options={engineOptions}
                    ariaLabel={t("ocrScroll.engineLabel")}
                    onChange={(engine) =>
                      onUpdateConfig((prev) => ({
                        ...prev,
                        ocr: { ...prev.ocr, engine },
                      }))
                    }
                  />
                }
              />

              <SettingRow
                label={t("ocrScroll.modelPackLabel")}
                description={t("ocrScroll.modelPackDesc")}
                control={
                  <div className="update-row-actions">
                    <StatusBadge tone={modelBadge.tone} label={modelBadge.label} />
                    {isModelInstalled && !isDownloadingModel ? (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={onRemoveOcrModels}
                      >
                        <TrashIcon size={13} />
                        <span>{t("ocrScroll.modelRemoveBtn")}</span>
                      </button>
                    ) : !isDownloadingModel ? (
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        onClick={onDownloadOcrModels}
                      >
                        {modelPhase === "error" ? (
                          <RefreshIcon size={13} />
                        ) : (
                          <DownloadUpdateIcon size={13} />
                        )}
                        <span>
                          {modelPhase === "error"
                            ? t("ocrScroll.modelRetryBtn")
                            : t("ocrScroll.modelDownloadBtn")}
                        </span>
                      </button>
                    ) : null}
                  </div>
                }
              />

              {isDownloadingModel ? (
                <div className="update-progress-wrap">
                  <div
                    className="update-progress-track"
                    role="progressbar"
                    aria-label={t("ocrScroll.modelPackLabel")}
                    aria-valuenow={downloadPercent ?? undefined}
                    aria-valuemin={0}
                    aria-valuemax={100}
                  >
                    <div
                      className={`update-progress-fill ${downloadPercent === null ? "is-indeterminate" : ""}`}
                      style={{ width: `${downloadPercent ?? 35}%` }}
                    />
                  </div>
                  <span className="update-progress-meta mono tabular">
                    {ocrModelStatus?.total_bytes
                      ? `${formatBytes(ocrModelStatus.downloaded_bytes)} / ${formatBytes(ocrModelStatus.total_bytes)}`
                      : formatBytes(ocrModelStatus?.downloaded_bytes ?? 0)}
                    {ocrModelStatus?.current_file
                      ? ` (${ocrModelStatus.current_file})`
                      : ""}
                  </span>
                </div>
              ) : null}

              {modelPhase === "error" && ocrModelStatus?.error ? (
                <div className="update-error-note" role="status">
                  {ocrModelStatus.error}
                </div>
              ) : null}

              {config.ocr.engine === "ppocr_v5" &&
              !isModelInstalled &&
              !isDownloadingModel ? (
                <div className="card-footnote">
                  <InfoIcon size={14} className="card-footnote-icon" />
                  <span>{t("ocrScroll.modelFallbackHint")}</span>
                </div>
              ) : null}
            </>
          ) : null}

          <SettingRow
            label={t("ocrScroll.languagesLabel")}
            description={
              showEnhancedPack
                ? t("ocrScroll.languagesDescEnhanced")
                : t("ocrScroll.languagesDesc")
            }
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
