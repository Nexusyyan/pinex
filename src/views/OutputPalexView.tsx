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
  ResolvedLocale,
} from "../types/ipc";
import {
  ConfirmDialog,
  FluentSlider,
  SegmentedControl,
  SettingRow,
  ToggleSwitch,
} from "../components/Controls";
import { InfoIcon, TrashIcon } from "../components/Icons";

interface OutputPalexViewProps {
  config: AppConfig;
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

  return (
    <div className="pane-container">
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("outputPalex.title")}
          </h1>
          <p className="pane-desc">{t("outputPalex.desc")}</p>
        </div>
      </div>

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
            <div className="chip-group">
              {TEMPLATE_TOKENS.map((token) => (
                <button
                  key={token}
                  type="button"
                  className="chip-btn mono"
                  onClick={() => appendToken(token)}
                >
                  + {token}
                </button>
              ))}
            </div>
            <div className="preview-strip">
              <span>{t("outputPalex.previewLabel")}:</span>
              <code>{filenamePreview}</code>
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
                checked={config.output.palex_compatible_clipboard}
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
        </div>
        <div className="info-banner">
          <div className="info-banner-body">
            <span className="info-banner-icon">
              <InfoIcon size={16} />
            </span>
            <div className="info-banner-desc">{t("outputPalex.palexNote")}</div>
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

          {config.history.enabled ? (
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
            </>
          ) : null}
        </div>

        {!config.history.enabled ? (
          <div className="info-banner">
            <div className="info-banner-body">
              <span className="info-banner-icon">
                <InfoIcon size={16} />
              </span>
              <div className="info-banner-desc">
                {t("outputPalex.historyOffBanner")}
              </div>
            </div>
          </div>
        ) : (
          <div className="setting-card">
            <div className="setting-row">
              <div className="setting-row-label">
                {t("outputPalex.historyListTitle", {
                  count: historyItems.length,
                })}
              </div>
              <button
                type="button"
                className="btn btn-sm btn-danger"
                disabled={historyItems.length === 0}
                onClick={() => setConfirmOpen(true)}
              >
                <TrashIcon size={14} />
                <span>{t("outputPalex.historyClearBtn")}</span>
              </button>
            </div>

            {historyItems.length === 0 ? (
              <div className="empty-state">{t("outputPalex.historyEmpty")}</div>
            ) : (
              <div className="data-table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th scope="col">{t("memory.colId")}</th>
                      <th scope="col">{t("memory.colResolution")}</th>
                      <th scope="col">{t("outputPalex.formatLabel")}</th>
                      <th scope="col">{t("memory.colMemory")}</th>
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
                        <td className="tabular">{formatBytes(item.file_size_bytes)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}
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
