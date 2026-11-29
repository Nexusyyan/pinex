import { bytesToMbNumber, formatBytes, formatMegabytes } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type { MemorySnapshot, PinSummary, PlatformOs } from "../types/ipc";
import { PaneHeader, StatusBadge } from "../components/Controls";
import { InfoIcon, RefreshIcon, TrashIcon } from "../components/Icons";

interface MemoryViewProps {
  memory: MemorySnapshot | null;
  pins: PinSummary[];
  platform: PlatformOs;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onRefresh: () => void;
  onReleaseIdleCaches: () => void;
  onCloseAllPins: () => void;
  onCloseSettingsWindow: () => void;
}

export function MemoryView({
  memory,
  pins,
  platform,
  t,
  onRefresh,
  onReleaseIdleCaches,
  onCloseAllPins,
  onCloseSettingsWindow,
}: MemoryViewProps) {
  const rssBytes = memory?.rss_bytes ?? 0;
  const rssMb = bytesToMbNumber(rssBytes);
  const virtualBytes = memory?.virtual_bytes ?? 0;
  const pinBytes = memory?.pin_pixel_bytes ?? 0;
  const liveBytes = memory?.live_buffer_bytes ?? 0;
  const activePins = memory?.active_pins ?? pins.length;
  const rssHealthy = rssMb < 35;
  const gaugePct = Math.min(100, Math.max(6, Math.round((rssMb / 40) * 100)));

  return (
    <div className="pane-container">
      <PaneHeader
        title={t("memory.title")}
        description={platform === "macos" ? undefined : t("memory.desc")}
        hideTitle={platform === "macos"}
        actions={
          platform === "macos" ? undefined : (
            <button type="button" className="btn btn-sm" onClick={onRefresh}>
              <RefreshIcon size={13} />
              <span>{t("memory.refresh")}</span>
            </button>
          )
        }
      />

      {/* Unified Hero Footprint Summary Card */}
      <section className="memory-hero-card">
        <div className="memory-hero-top">
          <div className="memory-hero-primary">
            <div className="memory-hero-eyebrow">{t("memory.metricRss")}</div>
            <div className="memory-hero-readout-row">
              <span className={`memory-hero-figure tabular${rssHealthy ? " ok" : " warn"}`}>
                {formatMegabytes(rssBytes)}
              </span>
              <span className={`emerald-pill${rssHealthy ? "" : " warn"}`}>
                <span className="emerald-dot" aria-hidden="true" />
                <span>
                  {rssHealthy ? t("memory.targetPill") : t("memory.targetElevated")}
                </span>
              </span>
            </div>
            <div className="memory-gauge-track" aria-hidden="true">
              <div
                className={`memory-gauge-fill${rssHealthy ? "" : " warn"}`}
                style={{ width: `${gaugePct}%` }}
              />
            </div>
          </div>

          {platform === "macos" ? (
            <button
              type="button"
              className="btn btn-sm btn-ghost memory-refresh-btn"
              onClick={onRefresh}
              aria-label={t("memory.refresh")}
              title={t("memory.refresh")}
            >
              <RefreshIcon size={13} />
              <span>{t("memory.refresh")}</span>
            </button>
          ) : null}
        </div>

        <div className="memory-hero-stats">
          <div className="memory-stat-cell">
            <span className="memory-stat-label">{t("memory.metricVirtual")}</span>
            <span className="memory-stat-val tabular">{formatBytes(virtualBytes)}</span>
          </div>
          <div className="memory-stat-cell">
            <span className="memory-stat-label">{t("memory.metricPins")}</span>
            <span className="memory-stat-val tabular">
              {activePins}
              {pinBytes > 0 ? (
                <span className="memory-stat-extra"> ({formatBytes(pinBytes)})</span>
              ) : null}
            </span>
          </div>
          <div className="memory-stat-cell">
            <span className="memory-stat-label">{t("memory.metricLiveBuf")}</span>
            <span className="memory-stat-val tabular">{formatBytes(liveBytes)}</span>
          </div>
        </div>
      </section>

      {/* Understated Ephemeral Settings WebView Bar */}
      <div className="ephemeral-bar">
        <div className="ephemeral-bar-lead">
          <span className="ephemeral-bar-icon" aria-hidden="true">
            <InfoIcon size={15} />
          </span>
          <div className="ephemeral-bar-text">
            <span className="ephemeral-bar-title">{t("memory.webviewTitle")}</span>
            <span className="ephemeral-bar-desc">{t("memory.webviewDesc")}</span>
          </div>
        </div>
        <button
          type="button"
          className="btn btn-primary btn-sm"
          onClick={onCloseSettingsWindow}
        >
          {t("memory.webviewCloseShort")}
        </button>
      </div>

      {/* Unified Ephemeral Workers Strip */}
      <section className="setting-section">
        <h2 className="section-heading">{t("memory.workersTitle")}</h2>
        <div className="setting-card">
          <div className="workers-split">
            <div className="worker-item">
              <span className="worker-name">{t("memory.ocrWorkerLabel")}</span>
              <StatusBadge
                tone={memory?.ocr_worker_running ? "warn" : "ok"}
                label={
                  memory?.ocr_worker_running
                    ? t("memory.workerRunningShort")
                    : t("memory.workerStoppedShort")
                }
              />
            </div>
            <div className="worker-item">
              <span className="worker-name">{t("memory.recordWorkerLabel")}</span>
              <StatusBadge
                tone={memory?.record_worker_running ? "warn" : "ok"}
                label={
                  memory?.record_worker_running
                    ? t("memory.workerRunningShort")
                    : t("memory.workerStoppedShort")
                }
              />
            </div>
          </div>
        </div>
      </section>

      {/* Active Pins: Compact Single-Row Strip when Empty, Expandable Table when > 0 */}
      <section className="setting-section">
        <div className="setting-card">
          <div className="pins-strip-header">
            <div className="pins-strip-lead">
              <span
                className={`pins-strip-dot${pins.length > 0 ? " active" : ""}`}
                aria-hidden="true"
              />
              <div className="pins-strip-copy">
                <span className="pins-strip-title">
                  {t("memory.pinsTitle", { count: pins.length })}
                </span>
                {pins.length === 0 ? (
                  <span className="pins-strip-empty">{t("memory.pinsEmpty")}</span>
                ) : null}
              </div>
            </div>
            <div className="pins-strip-actions">
              <button
                type="button"
                className="btn btn-sm"
                disabled={pins.length === 0}
                onClick={onReleaseIdleCaches}
              >
                {t("memory.releaseIdleBtn")}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-danger"
                disabled={pins.length === 0}
                onClick={onCloseAllPins}
              >
                <TrashIcon size={13} />
                <span>{t("memory.closeAllPinsBtn")}</span>
              </button>
            </div>
          </div>

          {pins.length > 0 ? (
            <div className="data-table-wrap pins-table-border">
              <table className="data-table">
                <thead>
                  <tr>
                    <th scope="col">{t("memory.colId")}</th>
                    <th scope="col">{t("memory.colResolution")}</th>
                    <th scope="col">{t("memory.colTransform")}</th>
                    <th scope="col">{t("memory.colState")}</th>
                    <th scope="col" className="col-num">
                      {t("memory.colMemory")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {pins.map((pin) => (
                    <tr key={String(pin.id)}>
                      <td className="mono">
                        {typeof pin.id === "number" ? `#${pin.id}` : pin.id}
                      </td>
                      <td className="tabular">
                        {pin.width} x {pin.height}
                      </td>
                      <td className="tabular">
                        {Math.round(pin.scale * 100)}% / {Math.round(pin.opacity * 100)}%
                      </td>
                      <td>
                        <div className="chip-group">
                          <StatusBadge
                            tone={pin.compressed ? "ok" : "neutral"}
                            label={
                              pin.compressed
                                ? t("memory.stateCompressed")
                                : t("memory.stateRaw")
                            }
                          />
                          {pin.click_through ? (
                            <StatusBadge
                              tone="warn"
                              label={t("memory.stateClickThrough")}
                            />
                          ) : null}
                        </div>
                      </td>
                      <td className="tabular mono col-num">
                        {formatBytes(pin.memory_bytes)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : null}
        </div>
      </section>

      {/* PixPin vs Pinex Memory Budget Comparison */}
      <section className="setting-section">
        <div className="section-heading">
          <span>{t("memory.budgetTitle")}</span>
          <span className="emerald-tag tabular">{t("memory.budgetSavings")}</span>
        </div>

        <div className="setting-card budget-card">
          <div className="budget-bars">
            <div className="budget-bar-row">
              <div className="budget-bar-head">
                <span className="budget-bar-name muted">
                  {t("memory.budgetColPixpin")}
                </span>
                <span className="budget-bar-num tabular muted">
                  {t("memory.budgetRowIdlePixpin")}
                </span>
              </div>
              <div className="budget-track" aria-hidden="true">
                <div className="budget-fill legacy" />
              </div>
            </div>

            <div className="budget-bar-row">
              <div className="budget-bar-head">
                <span className="budget-bar-name">{t("memory.budgetColPinex")}</span>
                <span className="budget-bar-num tabular emerald">
                  {t("memory.budgetRowIdlePinex")}
                </span>
              </div>
              <div className="budget-track" aria-hidden="true">
                <div className="budget-fill pinex" />
              </div>
            </div>
          </div>

          <div className="data-table-wrap">
            <table className="data-table compact">
              <caption className="visually-hidden">{t("memory.budgetDesc")}</caption>
              <thead>
                <tr>
                  <th scope="col">{t("memory.budgetColDimension")}</th>
                  <th scope="col">{t("memory.budgetColPixpin")}</th>
                  <th scope="col">{t("memory.budgetColPinex")}</th>
                </tr>
              </thead>
              <tbody>
                <tr>
                  <th scope="row">{t("memory.budgetRowIdle")}</th>
                  <td className="tabular muted-cell">
                    {t("memory.budgetRowIdlePixpin")}
                  </td>
                  <td className="tabular budget-highlight">
                    {t("memory.budgetRowIdlePinex")}
                  </td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowPost")}</th>
                  <td className="muted-cell">{t("memory.budgetRowPostPixpin")}</td>
                  <td className="budget-highlight">{t("memory.budgetRowPostPinex")}</td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowOcr")}</th>
                  <td className="muted-cell">{t("memory.budgetRowOcrPixpin")}</td>
                  <td className="budget-highlight">{t("memory.budgetRowOcrPinex")}</td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowBundle")}</th>
                  <td className="tabular muted-cell">
                    {t("memory.budgetRowBundlePixpin")}
                  </td>
                  <td className="tabular budget-highlight">
                    {t("memory.budgetRowBundlePinex")}
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </section>
    </div>
  );
}
