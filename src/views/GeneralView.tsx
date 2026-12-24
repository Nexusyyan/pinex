import { useEffect, useRef } from "react";
import { formatBytes } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  LanguagePref,
  PermissionKind,
  PermissionStatus,
  PlatformInfo,
  PlatformOs,
  ThemePref,
  UpdateStatusDto,
} from "../types/ipc";
import { BrandLogo } from "../components/BrandLogo";
import { ReleaseNotesContent } from "../components/ReleaseNotesContent";
import {
  PaneHeader,
  SegmentedControl,
  SettingRow,
  StatusBadge,
  ToggleSwitch,
} from "../components/Controls";
import {
  CopyIcon,
  DownloadUpdateIcon,
  ExternalLinkIcon,
  FolderShareIcon,
  RefreshIcon,
  ShieldIcon,
} from "../components/Icons";

interface GeneralViewProps {
  config: AppConfig;
  platform: PlatformOs;
  platformInfo: PlatformInfo | null;
  permissions: PermissionStatus | null;
  updateStatus: UpdateStatusDto | null;
  previewMode: boolean;
  highlightPermissions?: boolean;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onRefreshPermissions: () => void;
  onRequestPermission: (kind: PermissionKind) => void;
  onOpenPermissionSettings: (kind: PermissionKind) => void;
  onRevealApp: () => void;
  onRelaunchApp: () => void;
  onCheckUpdates: () => void;
  onInstallUpdate: () => void;
  onCancelUpdate: () => void;
  onOpenReleases: () => void;
  onNotify: (message: string) => void;
}

export function GeneralView({
  config,
  platform,
  platformInfo,
  permissions,
  updateStatus,
  previewMode,
  highlightPermissions = false,
  t,
  onUpdateConfig,
  onRefreshPermissions,
  onRequestPermission,
  onOpenPermissionSettings,
  onRevealApp,
  onRelaunchApp,
  onCheckUpdates,
  onInstallUpdate,
  onCancelUpdate,
  onOpenReleases,
  onNotify,
}: GeneralViewProps) {
  const permSectionRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (
      highlightPermissions &&
      permSectionRef.current &&
      typeof permSectionRef.current.scrollIntoView === "function"
    ) {
      permSectionRef.current.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  }, [highlightPermissions]);

  const languageOptions: ReadonlyArray<{ value: LanguagePref; label: string }> = [
    { value: "auto", label: t("general.languageAuto") },
    { value: "en", label: t("general.languageEn") },
    { value: "zh-CN", label: t("general.languageZh") },
  ];

  const themeOptions: ReadonlyArray<{ value: ThemePref; label: string }> = [
    { value: "system", label: t("general.themeSystem") },
    { value: "light", label: t("general.themeLight") },
    { value: "dark", label: t("general.themeDark") },
  ];

  const dataDir = platformInfo?.data_dir ?? "./pinex-data";
  const versionText = `v${platformInfo?.app_version ?? "0.1.10"}`;
  const modeBadgeLabel = platformInfo?.portable_mode
    ? t("app.portableBadge")
    : previewMode
      ? t("app.previewBadge")
      : t("app.standardBadge");

  const screenGranted = Boolean(permissions?.screen_recording);
  const accessGranted = Boolean(permissions?.accessibility);
  const needsAnyMacPerm = platform === "macos" && (!screenGranted || !accessGranted);

  const updatePhase = updateStatus?.phase ?? "idle";
  const isCheckingUpdate = updatePhase === "checking";
  const isDownloadingUpdate = updatePhase === "downloading";
  const isInstallingUpdate = updatePhase === "installing";
  const isUpdateBusy = isCheckingUpdate || isDownloadingUpdate || isInstallingUpdate;
  const latestVersion = updateStatus?.latest_version ?? "";
  const canInstallInApp =
    updateStatus?.can_install_in_app ??
    (platform === "windows" ? true : !platformInfo?.portable_mode);
  const downloadPercent =
    updateStatus?.total_bytes && updateStatus.total_bytes > 0
      ? Math.min(
          100,
          Math.round((updateStatus.downloaded_bytes / updateStatus.total_bytes) * 100),
        )
      : null;

  const updateBadge = (() => {
    switch (updatePhase) {
      case "checking":
        return { tone: "neutral" as const, label: t("general.updatesStatusChecking") };
      case "up_to_date":
        return { tone: "ok" as const, label: t("general.updatesStatusUpToDate") };
      case "available":
        return {
          tone: "ok" as const,
          label: t("general.updatesStatusAvailable", { version: latestVersion }),
        };
      case "downloading":
        return {
          tone: "neutral" as const,
          label:
            downloadPercent !== null
              ? t("general.updatesStatusDownloading", { percent: downloadPercent })
              : t("general.updatesStatusDownloadingIndet"),
        };
      case "installing":
        return { tone: "ok" as const, label: t("general.updatesStatusInstalling") };
      case "error":
        return { tone: "warn" as const, label: t("general.updatesStatusError") };
      default:
        return { tone: "neutral" as const, label: versionText };
    }
  })();

  const handleCopyPath = async () => {
    try {
      await navigator.clipboard.writeText(dataDir);
      onNotify(t("general.pathCopied"));
    } catch {
      onNotify(t("general.pathCopied"));
    }
  };

  return (
    <div className="pane-container">
      <PaneHeader
        title={t("general.title")}
        description={platform === "macos" ? undefined : t("general.desc")}
        hideTitle={platform === "macos"}
      />

      {/* Quiet Brand Identity Anchor */}
      <section className="brand-hero-card">
        <div className="brand-hero-lead">
          <BrandLogo size={42} variant="tile" className="brand-hero-logo" />
          <div className="brand-hero-meta">
            <div className="brand-hero-title-row">
              <span className="brand-hero-name">{t("app.name")}</span>
              <span className="brand-hero-ver mono tabular">{versionText}</span>
            </div>
            <p className="brand-hero-tagline">{t("general.tagline")}</p>
          </div>
        </div>
        <StatusBadge
          tone={platformInfo?.portable_mode ? "ok" : "neutral"}
          label={modeBadgeLabel}
        />
      </section>

      {/* Appearance & Startup */}
      <section className="setting-section">
        <h2 className="section-heading">{t("general.preferencesGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("general.languageLabel")}
            description={t("general.languageDesc")}
            control={
              <SegmentedControl
                value={config.language}
                options={languageOptions}
                ariaLabel={t("general.languageLabel")}
                onChange={(language) =>
                  onUpdateConfig((prev) => ({ ...prev, language }))
                }
              />
            }
          />
          <SettingRow
            label={t("general.themeLabel")}
            description={t("general.themeDesc")}
            control={
              <SegmentedControl
                value={config.theme}
                options={themeOptions}
                ariaLabel={t("general.themeLabel")}
                onChange={(theme) =>
                  onUpdateConfig((prev) => ({ ...prev, theme }))
                }
              />
            }
          />
          <SettingRow
            label={t("general.launchAtLoginLabel")}
            description={t("general.launchAtLoginDesc")}
            control={
              <ToggleSwitch
                checked={config.launch_at_login}
                ariaLabel={t("general.launchAtLoginLabel")}
                onChange={(launch_at_login) =>
                  onUpdateConfig((prev) => ({ ...prev, launch_at_login }))
                }
              />
            }
          />
        </div>
      </section>

      {/* Cross-Platform Software Updates */}
      <section className="setting-section">
        <div className="section-heading">
          <span>{t("general.updatesGroup")}</span>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={onOpenReleases}
          >
            <ExternalLinkIcon size={13} />
            <span>{t("general.updatesReleasesLink")}</span>
          </button>
        </div>
        <div className="setting-card">
          <SettingRow
            label={`${t("general.updatesVersionLabel")} ${versionText}`}
            description={t("general.updatesDesc")}
            control={
              <div className="update-row-actions">
                <StatusBadge tone={updateBadge.tone} label={updateBadge.label} />
                {updatePhase === "available" && latestVersion ? (
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    disabled={isUpdateBusy}
                    onClick={canInstallInApp ? onInstallUpdate : onOpenReleases}
                  >
                    <DownloadUpdateIcon size={13} />
                    <span>
                      {canInstallInApp
                        ? t("general.updatesInstallBtn", { version: latestVersion })
                        : t("general.updatesPortableBtn")}
                    </span>
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={isUpdateBusy}
                    onClick={onCheckUpdates}
                  >
                    <RefreshIcon size={13} />
                    <span>
                      {isCheckingUpdate
                        ? t("general.updatesCheckingBtn")
                        : t("general.updatesCheckBtn")}
                    </span>
                  </button>
                )}
              </div>
            }
          />

          {isDownloadingUpdate || isInstallingUpdate ? (
            <div className="update-progress-wrap">
              <div className="update-progress-track" role="progressbar" aria-valuenow={downloadPercent ?? undefined} aria-valuemin={0} aria-valuemax={100}>
                <div
                  className={`update-progress-fill ${downloadPercent === null && !isInstallingUpdate ? "is-indeterminate" : ""}`}
                  style={{ width: `${isInstallingUpdate ? 100 : (downloadPercent ?? 35)}%` }}
                />
              </div>
              <span className="update-progress-meta mono tabular">
                {isInstallingUpdate
                  ? t("general.updatesStatusInstalling")
                  : updateStatus?.total_bytes
                    ? `${formatBytes(updateStatus.downloaded_bytes)} / ${formatBytes(updateStatus.total_bytes)}`
                    : formatBytes(updateStatus?.downloaded_bytes ?? 0)}
              </span>
              {isDownloadingUpdate ? (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={onCancelUpdate}
                >
                  {t("general.updatesCancelBtn")}
                </button>
              ) : null}
            </div>
          ) : null}

          {(updatePhase === "available" ||
            updatePhase === "downloading" ||
            updatePhase === "installing") &&
          updateStatus?.release_notes ? (
            <div className="update-notes-panel">
              <div className="update-notes-title">
                {t("general.updatesNotesTitle", { version: latestVersion })}
              </div>
              <ReleaseNotesContent raw={updateStatus.release_notes} />
              {!canInstallInApp ? (
                <p className="update-notes-hint">
                  {platform === "macos" &&
                  updateStatus?.install_block_reason &&
                  (updateStatus.install_block_reason.includes("app_translocation") ||
                    updateStatus.install_block_reason.includes("read_only"))
                    ? t("general.updatesTranslocationHint")
                    : t("general.updatesPortableHint")}
                </p>
              ) : platformInfo?.portable_mode ? (
                <p className="update-notes-hint">{t("general.updatesPortableInPlaceHint")}</p>
              ) : null}
            </div>
          ) : null}

          {updatePhase === "error" && updateStatus?.error ? (
            <div className="update-error-note" role="status">
              {updateStatus.error}
            </div>
          ) : null}

          <SettingRow
            label={t("general.updatesAutoLabel")}
            description={t("general.updatesAutoDesc")}
            control={
              <ToggleSwitch
                checked={config.auto_check_updates}
                ariaLabel={t("general.updatesAutoLabel")}
                onChange={(auto_check_updates) =>
                  onUpdateConfig((prev) => ({ ...prev, auto_check_updates }))
                }
              />
            }
          />
        </div>
      </section>

      {/* Storage & Data Directory */}
      <section className="setting-section">
        <h2 className="section-heading">{t("general.storageGroup")}</h2>
        <div className="setting-card">
          <SettingRow
            label={t("general.dataDirLabel")}
            description={t("general.storageModeDesc")}
            vertical
          >
            <div className="path-box">
              <code className="path-code">{dataDir}</code>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void handleCopyPath()}
              >
                <CopyIcon size={14} />
                <span>{t("general.copyPath")}</span>
              </button>
            </div>
          </SettingRow>
        </div>
      </section>

      {/* OS System Permissions with Interactive Guided Onboarding */}
      <section
        ref={permSectionRef}
        className={`setting-section ${highlightPermissions ? "perm-section-highlight" : ""}`}
      >
        <div className="section-heading">
          <span>{t("general.permissionsGroup")}</span>
          {platform === "macos" ? (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              onClick={onRefreshPermissions}
            >
              <RefreshIcon size={13} />
              <span>{t("general.permissionsRefresh")}</span>
            </button>
          ) : null}
        </div>

        <div className="setting-card">
          {platform === "macos" ? (
            <>
              <SettingRow
                label={t("general.screenRecordingLabel")}
                description={t("general.screenRecordingDesc")}
                control={
                  <div className="perm-row-actions">
                    <StatusBadge
                      tone={screenGranted ? "ok" : "danger"}
                      label={
                        screenGranted
                          ? t("general.permGranted")
                          : t("general.permRequired")
                      }
                    />
                    {screenGranted ? (
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        onClick={() => onOpenPermissionSettings("screen_recording")}
                      >
                        <ExternalLinkIcon size={13} />
                        <span>{t("general.permOpenSettingsBtn")}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        onClick={() => onRequestPermission("screen_recording")}
                      >
                        <span>{t("general.permAuthorizeBtn")}</span>
                        <ExternalLinkIcon size={13} />
                      </button>
                    )}
                  </div>
                }
              />
              <SettingRow
                label={t("general.accessibilityLabel")}
                description={t("general.accessibilityDesc")}
                control={
                  <div className="perm-row-actions">
                    <StatusBadge
                      tone={accessGranted ? "ok" : "warn"}
                      label={
                        accessGranted
                          ? t("general.permGranted")
                          : t("general.permOptional")
                      }
                    />
                    {accessGranted ? (
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        onClick={() => onOpenPermissionSettings("accessibility")}
                      >
                        <ExternalLinkIcon size={13} />
                        <span>{t("general.permOpenSettingsBtn")}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => onRequestPermission("accessibility")}
                      >
                        <span>{t("general.permEnableBtn")}</span>
                        <ExternalLinkIcon size={13} />
                      </button>
                    )}
                  </div>
                }
              />

              {needsAnyMacPerm ? (
                <div className="perm-guide-panel">
                  <div className="perm-guide-header">
                    <ShieldIcon size={14} className="perm-guide-icon" />
                    <span className="perm-guide-title">{t("general.permGuideTitle")}</span>
                  </div>
                  <ol className="perm-guide-steps">
                    <li>{t("general.permGuideStep1")}</li>
                    <li>{t("general.permGuideStep2")}</li>
                    <li>{t("general.permGuideStep3")}</li>
                  </ol>
                  <div className="perm-guide-actions">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={onRevealApp}
                    >
                      <FolderShareIcon size={13} />
                      <span>{t("general.permRevealApp")}</span>
                    </button>
                    {!screenGranted ? (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={onRelaunchApp}
                      >
                        <RefreshIcon size={13} />
                        <span>{t("general.permRelaunchApp")}</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : null}
            </>
          ) : (
            <SettingRow
              label={t("general.permWinTitle")}
              description={t("general.permWinDesc")}
              control={<StatusBadge tone="ok" label={t("general.permGranted")} />}
            />
          )}
        </div>
      </section>
    </div>
  );
}
