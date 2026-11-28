import type { TranslationKey } from "../lib/i18n";
import type {
  AppConfig,
  LanguagePref,
  PermissionStatus,
  PlatformInfo,
  PlatformOs,
  ThemePref,
} from "../types/ipc";
import { SegmentedControl, SettingRow, StatusBadge, ToggleSwitch } from "../components/Controls";
import { CopyIcon, InfoIcon, RefreshIcon, ShieldIcon } from "../components/Icons";

interface GeneralViewProps {
  config: AppConfig;
  platform: PlatformOs;
  platformInfo: PlatformInfo | null;
  permissions: PermissionStatus | null;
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

  const dataDir = platformInfo?.data_dir ?? "./prtsc-tools-data";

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
      <div className="pane-header">
        <div>
          <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
            {t("general.title")}
          </h1>
          <p className="pane-desc">{t("general.desc")}</p>
        </div>
        {platformInfo ? (
          <div className="pane-header-actions">
            <StatusBadge
              tone={platformInfo.portable_mode ? "ok" : "neutral"}
              label={
                platformInfo.portable_mode
                  ? t("app.portableBadge")
                  : t("app.standardBadge")
              }
            />
          </div>
        ) : null}
      </div>

      <section className="setting-section">
        <h2 className="section-heading">{t("general.appearanceGroup")}</h2>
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
        </div>
      </section>

      <section className="setting-section">
        <h2 className="section-heading">{t("general.startupGroup")}</h2>
        <div className="setting-card">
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
          <SettingRow
            label={t("general.storageModeLabel")}
            description={t("general.storageModeDesc")}
            control={
              <StatusBadge
                tone={platformInfo?.portable_mode ? "ok" : "neutral"}
                label={
                  platformInfo?.portable_mode
                    ? t("app.portableBadge")
                    : t("app.standardBadge")
                }
              />
            }
          />
          <SettingRow label={t("general.dataDirLabel")} vertical>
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

      <section className="setting-section">
        <div className="section-heading">
          <span>{t("general.permissionsGroup")}</span>
          {platform === "macos" ? (
            <button
              type="button"
              className="btn btn-sm"
              onClick={onRefreshPermissions}
            >
              <RefreshIcon size={14} />
              <span>{t("general.permissionsRefresh")}</span>
            </button>
          ) : null}
        </div>

        {platform === "macos" ? (
          <>
            <div className="setting-card">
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
            </div>

            {(!permissions?.screen_recording || !permissions?.accessibility) ? (
              <div className="info-banner warn">
                <div className="info-banner-body">
                  <span className="info-banner-icon">
                    <ShieldIcon size={16} />
                  </span>
                  <div className="info-banner-desc">
                    {t("general.permMacGuidance")}
                  </div>
                </div>
              </div>
            ) : null}
          </>
        ) : (
          <div className="info-banner">
            <div className="info-banner-body">
              <span className="info-banner-icon">
                <InfoIcon size={16} />
              </span>
              <div>
                <div className="info-banner-title">{t("general.permWinTitle")}</div>
                <div className="info-banner-desc">{t("general.permWinDesc")}</div>
              </div>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
