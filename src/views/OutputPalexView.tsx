import { useId, useMemo, useState } from "react";
import {
  formatBytes,
  formatTimestampShort,
  renderFilenameTemplate,
} from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  HistoryItem,
  OutputFormat,
  PlatformOs,
  ResolvedLocale,
} from "../types/ipc";
import {
  ConfirmDialog,
  FluentSlider,
  PaneHeader,
  SegmentedControl,
  SettingRow,
  ToggleSwitch,
} from "../components/Controls";
import {
  ArrowRightIcon,
  FileImageIcon,
  InfoIcon,
  SaveAsIcon,
  TrashIcon,
} from "../components/Icons";

interface OutputPalexViewProps {
  config: AppConfig;
  platform: PlatformOs;
  locale: ResolvedLocale;
  historyItems: HistoryItem[];
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onClearHistory: () => void;
}

const TEMPLATE_TOKENS = ["{yyyy}", "{MM}", "{dd}", "{HH}", "{mm}", "{ss}"] as const;
const PREVIEW_DATE = new Date(2026, 10, 28, 19, 53, 12);

export function OutputPalexView({
  config,
  platform,
  locale,
  historyItems,
  t,
  onUpdateConfig,
  onClearHistory,
}: OutputPalexViewProps) {
  const saveDirId = useId();
  const templateId = useId();
  const [confirmOpen, setConfirmOpen] = useState(false);

  const formatOptions: ReadonlyArray<{ value: OutputFormat; label: string }> = [
    { value: "png", label: "PNG" },
    { value: "jpeg", label: "JPEG" },
    { value: "webp", label: "WebP" },
  ];

  const filenamePreview = useMemo(
    () =>
      renderFilenameTemplate(
        config.output.filename_template,
        config.output.format,
        PREVIEW_DATE,
      ),
    [config.output.filename_template, config.output.format],
  );

  const appendToken = (token: string) => {
    onUpdateConfig((prev) => ({
      ...prev,
      output: {
        ...prev.output,
        filename_template: `${prev.output.filename_template}${token}`,
      },
    }));
  };

  const palexEnabled = config.output.palex_compatible_clipboard;

  return (
    <div className="pane-container">
      <PaneHeader
        title={t("outputPalex.title")}
        description={t("outputPalex.desc")}
        hideTitle={platform === "macos"}
      />

      <section className="setting-section">
        <h2 className="section-heading">{t("outputPalex.fileGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("outputPalex.saveDirLabel")}
            description={t("outputPalex.saveDirDesc")}
            htmlFor={saveDirId}
            vertical
          >
            <input
              id={saveDirId}
              type="text"
              className="fluent-input mono"
              value={config.output.save_dir ?? ""}
              placeholder={t("outputPalex.saveDirPlaceholder")}
              onChange={(e) => {
                const raw = e.target.value;
                onUpdateConfig((prev) => ({
                  ...prev,
                  output: {
                    ...prev.output,
                    save_dir: raw.trim() === "" ? null : raw,
                  },
                }));
              }}
            />
          </SettingRow>

          <SettingRow
            label={t("outputPalex.templateLabel")}
            description={t("outputPalex.templateDesc")}
            htmlFor={templateId}
            vertical
          >
            <div className="template-editor-stack">
              <input
                id={templateId}
                type="text"
                className="fluent-input mono"
                value={config.output.filename_template}
                onChange={(e) => {
                  const filename_template = e.target.value;
                  onUpdateConfig((prev) => ({
                    ...prev,
                    output: { ...prev.output, filename_template },
                  }));
                }}
              />
              <div className="template-meta-row">
                <div className="chip-group">
                  {TEMPLATE_TOKENS.map((token) => (
                    <button
                      key={token}
                      type="button"
                      className="chip-btn mono compact"
                      onClick={() => appendToken(token)}
                    >
                      +{token}
                    </button>
                  ))}
                </div>
                <div className="filename-preview-pill">
                  <FileImageIcon size={13} className="filename-preview-icon" />
                  <span className="filename-preview-label">
                    {t("outputPalex.previewLabel")}
                  </span>
                  <code className="mono">{filenamePreview}</code>
                </div>
              </div>
            </div>
          </SettingRow>

          <SettingRow
            label={t("outputPalex.formatLabel")}
            description={t("outputPalex.formatDesc")}
            control={
              <SegmentedControl
                value={config.output.format}
                options={formatOptions}
                ariaLabel={t("outputPalex.formatLabel")}
                onChange={(format) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    output: { ...prev.output, format },
                  }))
                }
              />
            }
          />

          {config.output.format === "jpeg" ? (
            <SettingRow
              label={t("outputPalex.jpegQualityLabel")}
              description={t("outputPalex.jpegQualityDesc")}
              control={
                <FluentSlider
                  value={config.output.jpeg_quality}
                  min={60}
                  max={100}
                  step={1}
                  valueText={`${config.output.jpeg_quality}%`}
                  ariaLabel={t("outputPalex.jpegQualityLabel")}
                  onChange={(jpeg_quality) =>
                    onUpdateConfig((prev) => ({
                      ...prev,
                      output: { ...prev.output, jpeg_quality },
                    }))
                  }
                />
              }
            />
          ) : null}

          <div className="card-footnote">
            <SaveAsIcon size={14} className="card-footnote-icon" />
            <span>{t("outputPalex.saveAsNote")}</span>
          </div>
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("outputPalex.palexGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("outputPalex.palexLabel")}
            description={t("outputPalex.palexDesc")}
            control={
              <ToggleSwitch
                checked={palexEnabled}
                ariaLabel={t("outputPalex.palexLabel")}
                onChange={(palex_compatible_clipboard) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    output: { ...prev.output, palex_compatible_clipboard },
                  }))
                }
              />
            }
          />

          <div className={`palex-handoff-row${palexEnabled ? " active" : ""}`}>
            <div className="palex-handoff-chain">
              <span className="palex-node">{t("outputPalex.palexFlowPinex")}</span>
              <ArrowRightIcon size={13} className="palex-arrow" />
              <span className="palex-node">{t("outputPalex.palexFlowClipboard")}</span>
              <ArrowRightIcon size={13} className="palex-arrow" />
              <span className="palex-node accent">
                {t("outputPalex.palexFlowPalex")}
              </span>
            </div>
            <span className={`palex-handoff-status${palexEnabled ? " active" : ""}`}>
              <span className="palex-status-dot" aria-hidden="true" />
              <span>
                {palexEnabled
                  ? t("outputPalex.palexFlowActive")
                  : t("outputPalex.palexFlowPaused")}
              </span>
            </span>
          </div>

          <div className="card-footnote">
            <InfoIcon size={14} className="card-footnote-icon" />
            <span>{t("outputPalex.palexNote")}</span>
          </div>
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("outputPalex.historyGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("outputPalex.historyToggleLabel")}
            description={t("outputPalex.historyToggleDesc")}
            control={
              <ToggleSwitch
                checked={config.history.enabled}
                ariaLabel={t("outputPalex.historyToggleLabel")}
                onChange={(enabled) =>
                  onUpdateConfig((prev) => ({
                    ...prev,
                    history: { ...prev.history, enabled },
                  }))
                }
              />
            }
          />

          {!config.history.enabled ? (
            <div className="card-footnote">
              <InfoIcon size={14} className="card-footnote-icon" />
              <span>{t("outputPalex.historyOffBanner")}</span>
            </div>
          ) : (
            <>
              <SettingRow
                label={t("outputPalex.historyMaxItems")}
                control={
                  <FluentSlider
                    value={config.history.max_items}
                    min={10}
                    max={100}
                    step={5}
                    valueText={`${config.history.max_items}`}
                    ariaLabel={t("outputPalex.historyMaxItems")}
                    onChange={(max_items) =>
                      onUpdateConfig((prev) => ({
                        ...prev,
                        history: { ...prev.history, max_items },
                      }))
                    }
                  />
                }
              />
              <SettingRow
                label={t("outputPalex.historyMaxDisk")}
                control={
                  <FluentSlider
                    value={config.history.max_disk_mb}
                    min={16}
                    max={256}
                    step={16}
                    valueText={`${config.history.max_disk_mb} MB`}
                    ariaLabel={t("outputPalex.historyMaxDisk")}
                    onChange={(max_disk_mb) =>
                      onUpdateConfig((prev) => ({
                        ...prev,
                        history: { ...prev.history, max_disk_mb },
                      }))
                    }
                  />
                }
              />

              <div className="pins-strip-header history-strip-border">
                <span className="pins-strip-title">
                  {t("outputPalex.historyListTitle", {
                    count: historyItems.length,
                  })}
                </span>
                <button
                  type="button"
                  className="btn btn-sm btn-danger"
                  disabled={historyItems.length === 0}
                  onClick={() => setConfirmOpen(true)}
                >
                  <TrashIcon size={13} />
                  <span>{t("outputPalex.historyClearBtn")}</span>
                </button>
              </div>

              {historyItems.length === 0 ? (
                <div className="card-footnote">
                  <span>{t("outputPalex.historyEmpty")}</span>
                </div>
              ) : (
                <div className="data-table-wrap">
                  <table className="data-table compact">
                    <thead>
                      <tr>
                        <th scope="col">{t("memory.colId")}</th>
                        <th scope="col">{t("memory.colResolution")}</th>
                        <th scope="col">{t("outputPalex.formatLabel")}</th>
                        <th scope="col" className="col-num">
                          {t("memory.colMemory")}
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {historyItems.map((item) => (
                        <tr key={item.id}>
                          <td className="mono">
                            {formatTimestampShort(item.created_at_ms, locale)}
                          </td>
                          <td className="tabular">
                            {item.width} x {item.height}
                          </td>
                          <td className="mono">{item.format.toUpperCase()}</td>
                          <td className="tabular col-num">
                            {formatBytes(item.file_size_bytes)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </>
          )}
        </div>
      </section>

      <ConfirmDialog
        open={confirmOpen}
        title={t("outputPalex.confirmClearTitle")}
        description={t("outputPalex.confirmClearBody")}
        cancelLabel={t("outputPalex.confirmClearCancel")}
        confirmLabel={t("outputPalex.confirmClearConfirm")}
        onCancel={() => setConfirmOpen(false)}
        onConfirm={() => {
          setConfirmOpen(false);
          onClearHistory();
        }}
      />
    </div>
  );
}
