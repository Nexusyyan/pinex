import type { ReactNode } from "react";
import type { TranslationKey } from "../lib/i18n";
import type { PlatformInfo, SettingsTabId } from "../types/ipc";
import {
  ActivityMemoryIcon,
  CropPinIcon,
  FolderShareIcon,
  KeyboardIcon,
  ScanTextIcon,
  SlidersIcon,
  VideoRecordIcon,
} from "./Icons";

interface NavItemDef {
  id: SettingsTabId;
  labelKey: TranslationKey;
  icon: ReactNode;
}

const NAV_ITEMS: ReadonlyArray<NavItemDef> = [
  { id: "general", labelKey: "nav.general", icon: <SlidersIcon size={16} /> },
  { id: "hotkeys", labelKey: "nav.hotkeys", icon: <KeyboardIcon size={16} /> },
  { id: "capture-pin", labelKey: "nav.capturePin", icon: <CropPinIcon size={16} /> },
  { id: "output-palex", labelKey: "nav.outputPalex", icon: <FolderShareIcon size={16} /> },
  { id: "ocr-scroll", labelKey: "nav.ocrScroll", icon: <ScanTextIcon size={16} /> },
  { id: "recording", labelKey: "nav.recording", icon: <VideoRecordIcon size={16} /> },
  { id: "memory", labelKey: "nav.memory", icon: <ActivityMemoryIcon size={16} /> },
];

interface SidebarProps {
  activeTab: SettingsTabId;
  onSelectTab: (tab: SettingsTabId) => void;
  t: (key: TranslationKey, params?: Record<string, string | number>) => string;
  platformInfo: PlatformInfo | null;
  previewMode: boolean;
}

export function Sidebar({
  activeTab,
  onSelectTab,
  t,
  platformInfo,
  previewMode,
}: SidebarProps) {
  return (
    <aside className="app-sidebar">
      <nav aria-label={t("nav.landmark")}>
        <ul className="nav-list">
          {NAV_ITEMS.map((item) => {
            const label = t(item.labelKey);
            const active = activeTab === item.id;
            return (
              <li key={item.id}>
                <button
                  type="button"
                  className="nav-item-btn"
                  aria-current={active ? "page" : undefined}
                  aria-label={label}
                  title={label}
                  onClick={() => onSelectTab(item.id)}
                >
                  <span className="nav-item-icon">{item.icon}</span>
                  <span className="nav-item-label">{label}</span>
                </button>
              </li>
            );
          })}
        </ul>
      </nav>

      <div className="sidebar-footer">
        <div className="sidebar-mem-card">
          <div className="sidebar-mem-row">
            <span className="sidebar-mem-label">{t("nav.footerLabel")}</span>
            <span className="sidebar-mem-val tabular">{t("nav.footerTarget")}</span>
          </div>
          <div className="sidebar-mem-sub">{t("nav.footerWebview")}</div>
        </div>
        <div className="sidebar-meta-row tabular">
          <span>v{platformInfo?.app_version ?? "0.1.0"}</span>
          <span>
            {platformInfo?.portable_mode
              ? t("app.portableBadge")
              : previewMode
                ? t("app.previewBadge")
                : t("app.standardBadge")}
          </span>
        </div>
      </div>
    </aside>
  );
}
