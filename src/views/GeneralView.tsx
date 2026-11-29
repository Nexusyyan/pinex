import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  LanguagePref,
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
import { CopyIcon, RefreshIcon, ShieldIcon } from "../components/Icons";

interface GeneralViewProps {
  config: AppConfig;
  platform: PlatformOs;
  platformInfo: PlatformInfo | null;
  permissions: PermissionStatus | null;
  previewMode: boolean;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  onUpdateConfig: (updater: (prev: AppConfig) => AppConfig) => void;
  onRefreshPermissions: () => void;
  onNotify: (message: string) => void;
}

export function GeneralView({
  config,
  platform,
  platformInfo,
  permissions,
  previewMode,
  t,
  onUpdateConfig,
  onRefreshPermissions,
  onNotify,
}: GeneralViewProps) {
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

      {/* OS System Permissions */}
      <section className="setting-section">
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
                  <StatusBadge
                    tone={permissions?.screen_recording ? "ok" : "danger"}
                    label={
                      permissions?.screen_recording
                        ? t("general.permGranted")
                        : t("general.permRequired")
                    }
                  />
                }
              />
              <SettingRow
                label={t("general.accessibilityLabel")}
                description={t("general.accessibilityDesc")}
                control={
                  <StatusBadge
                    tone={permissions?.accessibility ? "ok" : "warn"}
                    label={
                      permissions?.accessibility
                        ? t("general.permGranted")
                        : t("general.permOptional")
                    }
                  />
                }
              />
              {(!permissions?.screen_recording || !permissions?.accessibility) ? (
                <div className="card-footnote warn">
                  <ShieldIcon size={14} className="card-footnote-icon" />
                  <span>{t("general.permMacGuidance")}</span>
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
