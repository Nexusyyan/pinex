import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  formatBytes,
  formatTimestampShort,
  renderFilenameTemplate,
} from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import { getHistoryPreview } from "../lib/ipc";
import type {
  AppConfig,
  HistoryItem,
  HistoryOriginalState,
  HistoryPreviewDto,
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
  StatusBadge,
  ToggleSwitch,
} from "../components/Controls";
import {
  AlertIcon,
  ArrowRightIcon,
  CloseGlyph,
  CopyIcon,
  EyeIcon,
  FileImageIcon,
  FolderShareIcon,
  InfoIcon,
  PinIcon,
  RefreshIcon,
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
  onRefreshHistory: () => void;
  onClearHistory: () => void;
  onCopyHistoryOriginal: (item: HistoryItem) => Promise<void>;
  onPinHistoryOriginal: (item: HistoryItem) => Promise<void>;
  onRevealHistoryItem: (item: HistoryItem) => Promise<void>;
  onSaveHistoryItemAs: (item: HistoryItem) => Promise<void>;
}

const TEMPLATE_TOKENS = ["{yyyy}", "{MM}", "{dd}", "{HH}", "{mm}", "{ss}"] as const;
const PREVIEW_DATE = new Date(2026, 10, 28, 19, 53, 12);

function extractFileBasename(rawPath: string | null | undefined): string | null {
  if (!rawPath) {
    return null;
  }
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return null;
  }
  const parts = trimmed.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : trimmed;
}

function stateBadgeTone(
  state: HistoryOriginalState,
): "ok" | "neutral" | "warn" {
  switch (state) {
    case "original_available":
      return "ok";
    case "original_missing":
      return "warn";
    case "thumbnail_only":
    default:
      return "neutral";
  }
}

function stateBadgeKey(state: HistoryOriginalState): TranslationKey {
  switch (state) {
    case "original_available":
      return "outputPalex.historyStateOriginal";
    case "original_missing":
      return "outputPalex.historyStateMissing";
    case "thumbnail_only":
    default:
      return "outputPalex.historyStateThumbnailOnly";
  }
}

interface HistoryPreviewDialogProps {
  item: HistoryItem | null;
  preview: HistoryPreviewDto | null;
  loading: boolean;
  busy: boolean;
  locale: ResolvedLocale;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onClose: () => void;
  onCopyOriginal: (item: HistoryItem) => Promise<void>;
  onPinOriginal: (item: HistoryItem) => Promise<void>;
  onRevealFile: (item: HistoryItem) => Promise<void>;
  onSaveAs: (item: HistoryItem) => Promise<void>;
}

function HistoryPreviewDialog({
  item,
  preview,
  loading,
  busy,
  locale,
  t,
  onClose,
  onCopyOriginal,
  onPinOriginal,
  onRevealFile,
  onSaveAs,
}: HistoryPreviewDialogProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const titleId = useId();

  useEffect(() => {
    const el = dialogRef.current;
    if (!el) {
      return;
    }
    if (item) {
      if (!el.open) {
        if (typeof el.showModal === "function") {
          el.showModal();
        } else {
          el.setAttribute("open", "true");
        }
      }
    } else if (el.open) {
      if (typeof el.close === "function") {
        el.close();
      } else {
        el.removeAttribute("open");
      }
    }
  }, [item]);

  // Fallback for browsers without native <dialog closedby="any"> support:
  // require both pointerdown and pointerup outside the dialog bounding box.
  useEffect(() => {
    const el = dialogRef.current;
    if (!el || !item) {
      return;
    }
    if (
      typeof HTMLDialogElement !== "undefined" &&
      "closedBy" in HTMLDialogElement.prototype
    ) {
      return;
    }
    const isOutside = (e: PointerEvent) => {
      const r = el.getBoundingClientRect();
      return (
        e.clientX < r.left ||
        e.clientX > r.right ||
        e.clientY < r.top ||
        e.clientY > r.bottom
      );
    };
    let pressedOutside = false;
    const onPointerDown = (e: PointerEvent) => {
      pressedOutside = isOutside(e);
    };
    const onPointerUp = (e: PointerEvent) => {
      if (pressedOutside && isOutside(e)) {
        if (typeof el.close === "function") {
          el.close();
        } else {
          onClose();
        }
      }
      pressedOutside = false;
    };
    el.addEventListener("pointerdown", onPointerDown);
    el.addEventListener("pointerup", onPointerUp);
    return () => {
      el.removeEventListener("pointerdown", onPointerDown);
      el.removeEventListener("pointerup", onPointerUp);
    };
  }, [item, onClose]);

  if (!item) {
    return null;
  }

  const activeEntry = preview?.entry ?? item;
  const isOriginal = activeEntry.original_state === "original_available";
  const displayName =
    extractFileBasename(activeEntry.saved_path) ??
    t("outputPalex.historyUntitled");
  const displayFormat = (
    activeEntry.original_format ?? activeEntry.format
  ).toUpperCase();
  const displaySize =
    activeEntry.original_file_size_bytes ?? activeEntry.file_size_bytes;

  return (
    <dialog
      ref={dialogRef}
      className="fluent-dialog history-preview-dialog"
      aria-labelledby={titleId}
      {...({ closedby: "any" } as Record<string, string>)}
      onClose={() => {
        if (dialogRef.current) {
          dialogRef.current.returnValue = "";
        }
        onClose();
      }}
      onCancel={(e) => {
        e.preventDefault();
        if (dialogRef.current && typeof dialogRef.current.close === "function") {
          dialogRef.current.close();
        } else {
          onClose();
        }
      }}
    >
      <div className="history-preview-head">
        <div className="history-preview-head-main">
          <h1 id={titleId} className="fluent-dialog-title history-preview-title">
            {displayName}
          </h1>
          <StatusBadge
            tone={stateBadgeTone(activeEntry.original_state)}
            label={t(stateBadgeKey(activeEntry.original_state))}
          />
          <span className="history-preview-time tabular">
            {formatTimestampShort(activeEntry.created_at_ms, locale)}
          </span>
        </div>
        <button
          type="button"
          className="btn btn-ghost btn-sm history-preview-close-btn"
          aria-label={t("outputPalex.previewCloseBtn")}
          onClick={() => {
            if (dialogRef.current && typeof dialogRef.current.close === "function") {
              dialogRef.current.close();
            } else {
              onClose();
            }
          }}
        >
          <CloseGlyph />
        </button>
      </div>

      <div className="fluent-dialog-body history-preview-body">
        <div className="history-preview-stage">
          {loading ? (
            <div className="history-preview-placeholder">
              <span>{t("outputPalex.previewLoading")}</span>
            </div>
          ) : preview?.data_url ? (
            <img
              src={preview.data_url}
              alt={displayName}
              className="history-preview-img"
            />
          ) : (
            <div className="history-preview-placeholder">
              <FileImageIcon size={28} />
              <span>{t("outputPalex.previewUnavailable")}</span>
            </div>
          )}
        </div>

        <dl className="history-preview-meta-grid">
          <div className="history-preview-meta-cell">
            <dt>{t("outputPalex.previewOriginalSize")}</dt>
            <dd className="tabular mono">
              {activeEntry.width} x {activeEntry.height}
            </dd>
          </div>
          <div className="history-preview-meta-cell">
            <dt>{t("outputPalex.previewThumbSize")}</dt>
            <dd className="tabular mono">
              {preview && preview.preview_width > 0
                ? `${preview.preview_width} x ${preview.preview_height}`
                : "<= 480 px"}
            </dd>
          </div>
          <div className="history-preview-meta-cell">
            <dt>{t("outputPalex.previewFormatSize")}</dt>
            <dd className="tabular mono">
              {displayFormat} / {formatBytes(displaySize)}
            </dd>
          </div>
        </dl>

        {activeEntry.original_state === "original_available" &&
        activeEntry.saved_path ? (
          <div className="history-preview-path-row">
            <span className="history-preview-path-label">
              {t("outputPalex.previewPathLabel")}
            </span>
            <code className="path-code mono" title={activeEntry.saved_path}>
              {activeEntry.saved_path}
            </code>
          </div>
        ) : activeEntry.original_state === "original_missing" ? (
          <div className="history-state-notice warn" role="status">
            <AlertIcon size={15} className="history-state-notice-icon" />
            <div className="history-state-notice-copy">
              <span>{t("outputPalex.historyHintMissing")}</span>
              {activeEntry.saved_path ? (
                <code className="mono history-missing-path" title={activeEntry.saved_path}>
                  {activeEntry.saved_path}
                </code>
              ) : null}
            </div>
          </div>
        ) : (
          <div className="history-state-notice neutral" role="status">
            <InfoIcon size={15} className="history-state-notice-icon" />
            <span>{t("outputPalex.historyHintThumbnailOnly")}</span>
          </div>
        )}
      </div>

      <div className="history-preview-foot">
        {isOriginal ? (
          <div className="history-preview-actions">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busy}
              onClick={() => void onCopyOriginal(activeEntry)}
            >
              <CopyIcon size={13} />
              <span>{t("outputPalex.historyCopyOriginalBtn")}</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => void onPinOriginal(activeEntry)}
            >
              <PinIcon size={13} />
              <span>{t("outputPalex.historyPinOriginalBtn")}</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => void onSaveAs(activeEntry)}
            >
              <SaveAsIcon size={13} />
              <span>{t("outputPalex.historySaveAsBtn")}</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => void onRevealFile(activeEntry)}
            >
              <FolderShareIcon size={13} />
              <span>{t("outputPalex.historyLocateBtn")}</span>
            </button>
          </div>
        ) : (
          <span className="history-preview-foot-hint">
            {t("outputPalex.historyOriginalUnavailableTip")}
          </span>
        )}
        <button
          type="button"
          className={`btn btn-sm${isOriginal ? "" : " btn-primary"}`}
          onClick={() => {
            if (dialogRef.current && typeof dialogRef.current.close === "function") {
              dialogRef.current.close();
            } else {
              onClose();
            }
          }}
        >
          {t("outputPalex.previewCloseBtn")}
        </button>
      </div>
    </dialog>
  );
}

export function OutputPalexView({
  config,
  platform,
  locale,
  historyItems,
  t,
  onUpdateConfig,
  onRefreshHistory,
  onClearHistory,
  onCopyHistoryOriginal,
  onPinHistoryOriginal,
  onRevealHistoryItem,
  onSaveHistoryItemAs,
}: OutputPalexViewProps) {
  const saveDirId = useId();
  const templateId = useId();
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [busyItemId, setBusyItemId] = useState<string | null>(null);
  const [previewMap, setPreviewMap] = useState<Record<string, HistoryPreviewDto>>({});
  const [activePreviewId, setActivePreviewId] = useState<string | null>(null);
  const [modalLoading, setModalLoading] = useState(false);
  const requestedPreviewIdsRef = useRef<Set<string>>(new Set());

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

  const historyCounts = useMemo(() => {
    let original = 0;
    let thumbnail = 0;
    let missing = 0;
    for (const item of historyItems) {
      if (item.original_state === "original_available") {
        original += 1;
      } else if (item.original_state === "original_missing") {
        missing += 1;
      } else {
        thumbnail += 1;
      }
    }
    return { original, thumbnail, missing };
  }, [historyItems]);

  // Lazily load lightweight <=480px thumbnail previews for visible history entries.
  useEffect(() => {
    if (!config.history.enabled || historyItems.length === 0) {
      requestedPreviewIdsRef.current.clear();
      return;
    }
    let cancelled = false;
    const toFetch = historyItems.filter(
      (item) =>
        item.thumbnail_available && !requestedPreviewIdsRef.current.has(item.id),
    );
    if (toFetch.length === 0) {
      return;
    }
    for (const item of toFetch) {
      requestedPreviewIdsRef.current.add(item.id);
    }
    void Promise.all(
      toFetch.map(async (item) => {
        try {
          const dto = await getHistoryPreview(item.id);
          if (!cancelled) {
            setPreviewMap((prev) => ({ ...prev, [item.id]: dto }));
          }
        } catch {
          requestedPreviewIdsRef.current.delete(item.id);
        }
      }),
    );
    return () => {
      cancelled = true;
    };
  }, [config.history.enabled, historyItems]);

  const activePreviewItem = useMemo(
    () => historyItems.find((item) => item.id === activePreviewId) ?? null,
    [historyItems, activePreviewId],
  );

  const openPreview = (item: HistoryItem) => {
    setActivePreviewId(item.id);
    setModalLoading(true);
    void getHistoryPreview(item.id)
      .then((dto) => {
        setPreviewMap((prev) => ({ ...prev, [item.id]: dto }));
      })
      .catch(() => {})
      .finally(() => {
        setModalLoading(false);
      });
  };

  const runItemAction = async (
    item: HistoryItem,
    fn: (entry: HistoryItem) => Promise<void>,
  ) => {
    setBusyItemId(item.id);
    try {
      await fn(item);
    } finally {
      setBusyItemId(null);
    }
  };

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
                <div className="pins-strip-copy">
                  <span className="pins-strip-title">
                    {t("outputPalex.historyListTitle", {
                      count: historyItems.length,
                    })}
                  </span>
                  {historyItems.length > 0 ? (
                    <span className="pins-strip-empty tabular">
                      {t("outputPalex.historySummaryCounts", historyCounts)}
                    </span>
                  ) : null}
                </div>
                <div className="pins-strip-actions">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={onRefreshHistory}
                  >
                    <RefreshIcon size={13} />
                    <span>{t("outputPalex.historyRefreshBtn")}</span>
                  </button>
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
              </div>

              {historyItems.length === 0 ? (
                <div className="card-footnote">
                  <span>{t("outputPalex.historyEmpty")}</span>
                </div>
              ) : (
                <div
                  className="history-list"
                  role="list"
                  aria-label={t("outputPalex.historyListTitle", {
                    count: historyItems.length,
                  })}
                >
                  {historyItems.map((item) => {
                    const isOriginal = item.original_state === "original_available";
                    const isBusy = busyItemId === item.id;
                    const cachedPreview = previewMap[item.id];
                    const title =
                      extractFileBasename(item.saved_path) ??
                      t("outputPalex.historyUntitled");
                    const displayFormat = (
                      item.original_format ?? item.format
                    ).toUpperCase();
                    const displaySize =
                      item.original_file_size_bytes ?? item.file_size_bytes;
                    const unavailableTitle = isOriginal
                      ? undefined
                      : t("outputPalex.historyOriginalUnavailableTip");

                    return (
                      <div
                        key={item.id}
                        role="listitem"
                        className={`history-entry-row state-${item.original_state}`}
                        data-history-id={item.id}
                        data-original-state={item.original_state}
                      >
                        <button
                          type="button"
                          className="history-thumb-btn"
                          aria-label={`${t("outputPalex.historyPreviewBtn")}: ${title}`}
                          onClick={() => openPreview(item)}
                        >
                          {cachedPreview?.data_url ? (
                            <img
                              src={cachedPreview.data_url}
                              alt=""
                              className="history-thumb-img"
                              loading="lazy"
                            />
                          ) : (
                            <FileImageIcon size={18} className="history-thumb-fallback" />
                          )}
                        </button>

                        <div className="history-entry-main">
                          <div className="history-entry-title-row">
                            <span className="history-entry-name" title={title}>
                              {title}
                            </span>
                            <StatusBadge
                              tone={stateBadgeTone(item.original_state)}
                              label={t(stateBadgeKey(item.original_state))}
                            />
                          </div>

                          <div className="history-entry-meta tabular">
                            <span className="mono">
                              {item.width} x {item.height}
                            </span>
                            <span className="history-meta-sep" aria-hidden="true">
                              |
                            </span>
                            <span className="mono">{displayFormat}</span>
                            <span className="history-meta-sep" aria-hidden="true">
                              |
                            </span>
                            <span className="mono">{formatBytes(displaySize)}</span>
                            <span className="history-meta-sep" aria-hidden="true">
                              |
                            </span>
                            <span>
                              {formatTimestampShort(item.created_at_ms, locale)}
                            </span>
                          </div>

                          {item.original_state === "original_available" &&
                          item.saved_path ? (
                            <div
                              className="history-entry-detail mono"
                              title={item.saved_path}
                            >
                              {item.saved_path}
                            </div>
                          ) : item.original_state === "original_missing" ? (
                            <div className="history-entry-detail warn">
                              <span>{t("outputPalex.historyHintMissing")}</span>
                            </div>
                          ) : (
                            <div className="history-entry-detail muted">
                              <span>{t("outputPalex.historyHintThumbnailOnly")}</span>
                            </div>
                          )}
                        </div>

                        <div className="history-entry-actions">
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => openPreview(item)}
                          >
                            <EyeIcon size={13} />
                            <span>{t("outputPalex.historyPreviewBtn")}</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={!isOriginal || isBusy}
                            title={unavailableTitle}
                            onClick={() =>
                              void runItemAction(item, onCopyHistoryOriginal)
                            }
                          >
                            <CopyIcon size={13} />
                            <span>{t("outputPalex.historyCopyOriginalBtn")}</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={!isOriginal || isBusy}
                            title={unavailableTitle}
                            onClick={() =>
                              void runItemAction(item, onPinHistoryOriginal)
                            }
                          >
                            <PinIcon size={13} />
                            <span>{t("outputPalex.historyPinOriginalBtn")}</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={!isOriginal || isBusy}
                            title={unavailableTitle}
                            onClick={() =>
                              void runItemAction(item, onRevealHistoryItem)
                            }
                          >
                            <FolderShareIcon size={13} />
                            <span>{t("outputPalex.historyLocateBtn")}</span>
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </>
          )}
        </div>
      </section>

      <HistoryPreviewDialog
        item={activePreviewItem}
        preview={activePreviewItem ? previewMap[activePreviewItem.id] ?? null : null}
        loading={modalLoading}
        busy={activePreviewItem !== null && busyItemId === activePreviewItem.id}
        locale={locale}
        t={t}
        onClose={() => setActivePreviewId(null)}
        onCopyOriginal={(entry) => runItemAction(entry, onCopyHistoryOriginal)}
        onPinOriginal={(entry) => runItemAction(entry, onPinHistoryOriginal)}
        onRevealFile={(entry) => runItemAction(entry, onRevealHistoryItem)}
        onSaveAs={(entry) => runItemAction(entry, onSaveHistoryItemAs)}
      />

      <ConfirmDialog
        open={confirmOpen}
        title={t("outputPalex.confirmClearTitle")}
        description={t("outputPalex.confirmClearBody")}
        cancelLabel={t("outputPalex.confirmClearCancel")}
        confirmLabel={t("outputPalex.confirmClearConfirm")}
        onCancel={() => setConfirmOpen(false)}
        onConfirm={() => {
          setConfirmOpen(false);
          setPreviewMap({});
          requestedPreviewIdsRef.current.clear();
          onClearHistory();
        }}
      />
    </div>
  );
}
