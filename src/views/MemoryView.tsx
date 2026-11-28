import { bytesToMbNumber, formatBytes, formatMegabytes } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type { MemorySnapshot, PinSummary } from "../types/ipc";
import { StatusBadge } from "../components/Controls";
import { InfoIcon, RefreshIcon, TrashIcon } from "../components/Icons";

interface MemoryViewProps {
  memory: MemorySnapshot | null;
  pins: PinSummary[];
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onRefresh: () => void;
  onReleaseIdleCaches: () => void;
  onCloseAllPins: () => void;
  onCloseSettingsWindow: () => void;
}

export function MemoryView({
  memory,
  pins,
  t,
  onRefresh,
  onReleaseIdleCaches,
  onCloseAllPins,
  onCloseSettingsWindow,
}: MemoryViewProps) {
  const rssBytes = memory?.rss_bytes ?? 0;
  const virtualBytes = memory?.virtual_bytes ?? 0;
  const pinBytes = memory?.pin_pixel_bytes ?? 0;
  const liveBytes = memory?.live_buffer_bytes ?? 0;
  const activePins = memory?.active_pins ?? pins.length;
  const rssHealthy = bytesToMbNumber(rssBytes) < 35;

  return (
    <div className="pane-container">
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("memory.title")}
          </h1>
          <p className="pane-desc">{t("memory.desc")}</p>
        </div>
        <div className="pane-header-actions">
          <button type="button" className="btn" onClick={onRefresh}>
            <RefreshIcon size={14} />
            <span>{t("memory.refresh")}</span>
          </button>
        </div>
      </div>

      {/* Live Telemetry Strip */}
      <div className="telemetry-grid">
        <div className="telemetry-card">
          <span className="telemetry-label">{t("memory.metricRss")}</span>
          <span className={`telemetry-value tabular${rssHealthy ? " ok" : ""}`}>
            {formatMegabytes(rssBytes)}
          </span>
          <span className="telemetry-sub">{t("memory.metricRssSub")}</span>
        </div>

        <div className="telemetry-card">
          <span className="telemetry-label">{t("memory.metricVirtual")}</span>
          <span className="telemetry-value tabular">
            {formatBytes(virtualBytes)}
          </span>
          <span className="telemetry-sub">{t("memory.metricVirtualSub")}</span>
        </div>

        <div className="telemetry-card">
          <span className="telemetry-label">{t("memory.metricPins")}</span>
          <span className="telemetry-value tabular">{activePins}</span>
          <span className="telemetry-sub tabular">
            {t("memory.metricPinsSub", { bytes: formatBytes(pinBytes) })}
          </span>
        </div>

        <div className="telemetry-card">
          <span className="telemetry-label">{t("memory.metricLiveBuf")}</span>
          <span className="telemetry-value tabular">
            {formatBytes(liveBytes)}
          </span>
          <span className="telemetry-sub">{t("memory.metricLiveBufSub")}</span>
        </div>
      </div>

      {/* Ephemeral Settings WebView Banner */}
      <div className="info-banner accent">
        <div className="info-banner-body">
          <span className="info-banner-icon">
            <InfoIcon size={16} />
          </span>
          <div>
            <div className="info-banner-title">{t("memory.webviewTitle")}</div>
            <div className="info-banner-desc">{t("memory.webviewDesc")}</div>
          </div>
        </div>
        <button
          type="button"
          className="btn btn-primary btn-sm"
          onClick={onCloseSettingsWindow}
        >
          {t("memory.webviewCloseBtn")}
        </button>
      </div>

      {/* Ephemeral Worker Status Badges */}
      <section className="setting-section">
        <h2 className="section-heading">{t("memory.workersTitle")}</h2>
        <div className="worker-grid">
          <div className="worker-card">
            <span className="worker-name">{t("memory.ocrWorkerLabel")}</span>
            <StatusBadge
              tone={memory?.ocr_worker_running ? "warn" : "ok"}
              label={
                memory?.ocr_worker_running
                  ? t("memory.workerRunning")
                  : t("memory.workerStopped")
              }
            />
          </div>
          <div className="worker-card">
            <span className="worker-name">{t("memory.recordWorkerLabel")}</span>
            <StatusBadge
              tone={memory?.record_worker_running ? "warn" : "ok"}
              label={
                memory?.record_worker_running
                  ? t("memory.workerRunning")
                  : t("memory.workerStopped")
              }
            />
          </div>
        </div>
      </section>

      {/* Active Pins & Cache Reclamation Controls */}
      <section className="setting-section">
        <div className="section-heading">
          <span>{t("memory.pinsTitle", { count: pins.length })}</span>
          <div className="pane-header-actions">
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
              <TrashIcon size={14} />
              <span>{t("memory.closeAllPinsBtn")}</span>
            </button>
          </div>
        </div>

        <div className="setting-card">
          {pins.length === 0 ? (
            <div className="empty-state">{t("memory.pinsEmpty")}</div>
          ) : (
            <div className="data-table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th scope="col">{t("memory.colId")}</th>
                    <th scope="col">{t("memory.colResolution")}</th>
                    <th scope="col">{t("memory.colTransform")}</th>
                    <th scope="col">{t("memory.colState")}</th>
                    <th scope="col">{t("memory.colMemory")}</th>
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
                        {Math.round(pin.scale * 100)}% /{" "}
                        {Math.round(pin.opacity * 100)}%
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
                      <td className="tabular mono">
                        {formatBytes(pin.memory_bytes)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </section>

      {/* PixPin vs prtsc-tools Architectural Budget Breakdown */}
      <section className="setting-section">
        <h2 className="section-heading">{t("memory.budgetTitle")}</h2>
        <div className="setting-card">
          <div className="budget-bars">
            <div className="budget-bar-row">
              <div className="budget-bar-head">
                <span>{t("memory.budgetColPixpin")}</span>
                <span className="tabular">
                  {t("memory.budgetRowIdlePixpin")}
                </span>
              </div>
              <div className="budget-track" aria-hidden="true">
                <div className="budget-fill legacy" />
              </div>
            </div>

            <div className="budget-bar-row">
              <div className="budget-bar-head">
                <span>{t("memory.budgetColPrtsc")}</span>
                <span className="tabular budget-highlight">
                  {t("memory.budgetRowIdlePrtsc")}
                </span>
              </div>
              <div className="budget-track" aria-hidden="true">
                <div className="budget-fill prtsc" />
              </div>
            </div>
          </div>

          <div className="data-table-wrap">
            <table className="data-table">
              <caption className="visually-hidden">
                {t("memory.budgetDesc")}
              </caption>
              <thead>
                <tr>
                  <th scope="col">{t("memory.budgetColDimension")}</th>
                  <th scope="col">{t("memory.budgetColPixpin")}</th>
                  <th scope="col">{t("memory.budgetColPrtsc")}</th>
                </tr>
              </thead>
              <tbody>
                <tr>
                  <th scope="row">{t("memory.budgetRowIdle")}</th>
                  <td className="tabular">{t("memory.budgetRowIdlePixpin")}</td>
                  <td className="tabular budget-highlight">
                    {t("memory.budgetRowIdlePrtsc")}
                  </td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowPost")}</th>
                  <td>{t("memory.budgetRowPostPixpin")}</td>
                  <td className="budget-highlight">
                    {t("memory.budgetRowPostPrtsc")}
                  </td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowOcr")}</th>
                  <td>{t("memory.budgetRowOcrPixpin")}</td>
                  <td className="budget-highlight">
                    {t("memory.budgetRowOcrPrtsc")}
                  </td>
                </tr>
                <tr>
                  <th scope="row">{t("memory.budgetRowBundle")}</th>
                  <td className="tabular">
                    {t("memory.budgetRowBundlePixpin")}
                  </td>
                  <td className="tabular budget-highlight">
                    {t("memory.budgetRowBundlePrtsc")}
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
