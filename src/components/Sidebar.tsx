import type { MouseEvent, ReactNode } from "react";
import { bytesToMbNumber, formatMegabytes } from "../lib/format";
import type { TranslationKey } from "../lib/i18n";
import { startSettingsWindowDrag } from "../lib/ipc";
import type {
  MemorySnapshot,
  PlatformInfo,
  PlatformOs,
  SettingsTabId,
} from "../types/ipc";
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
  platform: PlatformOs;
  platformInfo: PlatformInfo | null;
  memory: MemorySnapshot | null;
}

export function Sidebar({
  activeTab,
  onSelectTab,
  t,
  platform,
  platformInfo,
  memory,
}: SidebarProps) {
  const rssBytes = memory?.rss_bytes ?? 0;
  const rssMb = bytesToMbNumber(rssBytes);
  const rssText = memory ? formatMegabytes(rssBytes) : "-- MB";
  const versionText = `v${platformInfo?.app_version ?? "0.1.10"}`;

  const handleDragMouseDown = (event: MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    void startSettingsWindowDrag();
  };

  return (
    <aside className="app-sidebar">
      {platform === "macos" ? (
        <div
          className="sidebar-traffic-inset"
          data-tauri-drag-region=""
          onMouseDown={handleDragMouseDown}
        />
      ) : null}

      <nav className="sidebar-nav" aria-label={t("nav.landmark")}>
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
        <button
          type="button"
          className="sidebar-status-btn tabular"
          onClick={() => onSelectTab("memory")}
          title={t("titlebar.rssLabel", { mb: rssText })}
        >
          <span
            className={`sidebar-status-dot${rssMb >= 35 ? " warn" : ""}`}
            aria-hidden="true"
          />
          <span className="sidebar-status-rss">{rssText}</span>
          <span className="sidebar-status-sep" aria-hidden="true">
            {"\u00b7"}
          </span>
          <span className="sidebar-status-ver">{versionText}</span>
        </button>
      </div>
    </aside>
  );
}
