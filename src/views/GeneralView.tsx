import { useEffect, useRef } from "react";
import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  LanguagePref,
  PermissionKind,
  PermissionStatus,
  PlatformInfo,
  PlatformOs,
  ThemePref,
} from "../types/ipc";
import { BrandLogo } from "../components/BrandLogo";
import {
  PaneHeader,
  SegmentedControl,
  SettingRow,
  StatusBadge,
  ToggleSwitch,
} from "../components/Controls";
import {
  CopyIcon,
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
  previewMode: boolean;
  highlightPermissions?: boolean;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onRefreshPermissions: () => void;
  onRequestPermission: (kind: PermissionKind) => void;
  onOpenPermissionSettings: (kind: PermissionKind) => void;
  onRevealApp: () => void;
  onRelaunchApp: () => void;
  onNotify: (message: string) => void;
}

export function GeneralView({
  config,
  platform,
  platformInfo,
  permissions,
  previewMode,
  highlightPermissions = false,
  t,
  onUpdateConfig,
  onRefreshPermissions,
  onRequestPermission,
  onOpenPermissionSettings,
  onRevealApp,
  onRelaunchApp,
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
  const versionText = `v${platformInfo?.app_version ?? "0.1.0"}`;
  const modeBadgeLabel = platformInfo?.portable_mode
    ? t("app.portableBadge")
    : previewMode
      ? t("app.previewBadge")
      : t("app.standardBadge");

  const screenGranted = Boolean(permissions?.screen_recording);
  const accessGranted = Boolean(permissions?.accessibility);
  const needsAnyMacPerm = platform === "macos" && (!screenGranted || !accessGranted);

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
