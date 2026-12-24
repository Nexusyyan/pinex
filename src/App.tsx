import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  formatHotkeyDisplay,
  parseHotkeyConflictError,
  resolveEffectiveLocale,
  resolveEffectiveTheme,
  resolveQueryOverrides,
} from "./lib/format";
import { createTranslator, type TranslationKey } from "./lib/i18n";
import {
  cancelUpdateDownload,
  checkForUpdates,
  checkPermissions,
  clearHistory,
  closeAllPins,
  closeSettingsWindow,
  copyHistoryOriginal,
  downloadOcrModels,
  getConfig,
  getHistoryItems,
  getMemoryStats,
  getOcrModelStatus,
  getPlatformInfo,
  getUpdateStatus,
  installUpdate,
  isTauriRuntime,
  listActivePins,
  openPermissionSettings,
  openReleasesPage,
  pinHistoryOriginal,
  quitApp,
  relaunchApp,
  releaseIdlePinCaches,
  removeOcrModels,
  requestPermission,
  revealAppInFinder,
  revealHistoryItem,
  saveConfig,
  saveHistoryItemAs,
  triggerCapture,
  triggerPinClipboard,
} from "./lib/ipc";
import type {
  AppConfig,
  HistoryItem,
  HotkeyActionKey,
  HotkeyConflictError,
  MemorySnapshot,
  OcrModelStatusDto,
  PermissionKind,
  PermissionStatus,
  PinSummary,
  PlatformInfo,
  PlatformOs,
  ResolvedLocale,
  ResolvedTheme,
  SettingsTabId,
  UpdateStatusDto,
} from "./types/ipc";
import { Sidebar } from "./components/Sidebar";
import { TitleBar } from "./components/TitleBar";
import { TrayPopup } from "./components/TrayPopup";
import { GeneralView } from "./views/GeneralView";
import { HotkeysView } from "./views/HotkeysView";
import { CapturePinView } from "./views/CapturePinView";
import { OutputPalexView } from "./views/OutputPalexView";
import { OcrScrollView } from "./views/OcrScrollView";
import { RecordingView } from "./views/RecordingView";
import { MemoryView } from "./views/MemoryView";

const TAB_TITLE_KEYS: Record<SettingsTabId, TranslationKey> = {
  general: "general.title",
  hotkeys: "hotkeys.title",
  "capture-pin": "capturePin.title",
  "output-palex": "outputPalex.title",
  "ocr-scroll": "ocrScroll.title",
  recording: "recording.title",
  memory: "memory.title",
};

const HOTKEY_ACTION_LABEL_KEYS: Record<HotkeyActionKey, TranslationKey> = {
  capture_region: "hotkeys.captureRegion",
  capture_last_region: "hotkeys.captureLastRegion",
  pin_clipboard: "hotkeys.pinClipboard",
  toggle_pins_clickthrough: "hotkeys.toggleClickthrough",
  scroll_capture: "hotkeys.scrollCapture",
  record_screen: "hotkeys.recordScreen",
};

function readSystemDarkPreference(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function App() {
  const queryOverrides = useMemo(
    () =>
      resolveQueryOverrides(
        typeof window !== "undefined" ? window.location.search : "",
      ),
    [],
  );

  if (queryOverrides.view === "tray") {
    return <TrayPopup />;
  }

  return <SettingsApp queryOverrides={queryOverrides} />;
}

function SettingsApp({
  queryOverrides,
}: {
  queryOverrides: ReturnType<typeof resolveQueryOverrides>;
}) {
  const [activeTab, setActiveTab] = useState<SettingsTabId>(
    queryOverrides.tab ?? "general",
  );
  const [highlightPermissions, setHighlightPermissions] = useState<boolean>(
    queryOverrides.guide === "permissions",
  );
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [platformInfo, setPlatformInfo] = useState<PlatformInfo | null>(null);
  const [permissions, setPermissions] = useState<PermissionStatus | null>(null);
  const [updateStatus, setUpdateStatus] = useState<UpdateStatusDto | null>(null);
  const [ocrModelStatus, setOcrModelStatus] = useState<OcrModelStatusDto | null>(null);
  const [memory, setMemory] = useState<MemorySnapshot | null>(null);
  const [pins, setPins] = useState<PinSummary[]>([]);
  const [historyItems, setHistoryItems] = useState<HistoryItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [systemDark, setSystemDark] = useState<boolean>(readSystemDarkPreference);
  const [manualThemeOverride, setManualThemeOverride] = useState<
    ResolvedTheme | undefined
  >(queryOverrides.theme);
  const [manualLocaleOverride, setManualLocaleOverride] = useState<
    ResolvedLocale | undefined
  >(queryOverrides.locale);
  const [toast, setToast] = useState<string | null>(null);
  const [hotkeyError, setHotkeyError] = useState<HotkeyConflictError | null>(null);

  const toastTimerRef = useRef<number | null>(null);
  const previewMode = !isTauriRuntime();

  const effectivePlatform: PlatformOs =
    queryOverrides.platform ?? platformInfo?.os ?? "macos";

  const effectiveTheme: ResolvedTheme = resolveEffectiveTheme(
    config?.theme ?? "system",
    systemDark,
    manualThemeOverride,
  );

  const effectiveLocale: ResolvedLocale = resolveEffectiveLocale(
    config?.language ?? "auto",
    typeof navigator !== "undefined" ? navigator.language : "en",
    manualLocaleOverride,
  );

  const t = useMemo(() => createTranslator(effectiveLocale), [effectiveLocale]);

  const showToast = useCallback((message: string) => {
    setToast(message);
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(() => {
      setToast(null);
      toastTimerRef.current = null;
    }, 2400);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = (event: MediaQueryListEvent) => {
      setSystemDark(event.matches);
    };
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme", effectiveTheme);
    root.setAttribute("data-platform", effectivePlatform);
    root.lang = effectiveLocale;
    root.classList.toggle("dark", effectiveTheme === "dark");
  }, [effectiveTheme, effectivePlatform, effectiveLocale]);

  const loadAllData = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const info = await getPlatformInfo();
      const osHint = queryOverrides.platform ?? info.os;
      const [cfg, perms, mem, activePins, history, upd, ocrModel] = await Promise.all([
        getConfig(osHint),
        checkPermissions(),
        getMemoryStats(),
        listActivePins(),
        getHistoryItems(),
        getUpdateStatus(),
        getOcrModelStatus(),
      ]);
      setPlatformInfo(info);
      setConfig(cfg);
      setPermissions(perms);
      setMemory(mem);
      setPins(activePins);
      setHistoryItems(history);
      setUpdateStatus(upd);
      setOcrModelStatus(ocrModel);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setLoadError(msg);
    } finally {
      setLoading(false);
    }
  }, [queryOverrides.platform]);

  useEffect(() => {
    void loadAllData();
  }, [loadAllData]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing || effectivePlatform !== "macos") {
        return;
      }
      if (event.metaKey && !event.ctrlKey && !event.altKey) {
        const key = event.key.toLowerCase();
        if (key === "q") {
          event.preventDefault();
          void quitApp();
        } else if (key === "w") {
          event.preventDefault();
          void closeSettingsWindow();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [effectivePlatform]);

  const refreshTelemetry = useCallback(async () => {
    try {
      const [mem, activePins] = await Promise.all([
        getMemoryStats(),
        listActivePins(),
      ]);
      setMemory(mem);
      setPins(activePins);
    } catch {
      // Ignore transient telemetry polling failures.
    }
  }, []);

  useEffect(() => {
    if (activeTab !== "memory" || loading) {
      return;
    }
    const id = window.setInterval(() => {
      void refreshTelemetry();
    }, 3000);
    return () => window.clearInterval(id);
  }, [activeTab, loading, refreshTelemetry]);

  const handleUpdateConfig = useCallback(
    (updater: (prev: AppConfig) => AppConfig) => {
      setConfig((prev) => {
        if (!prev) {
          return prev;
        }
        const prevSnapshot = prev;
        const next = updater(prev);
        if (next === prev) {
          return prev;
        }
        if (next.theme !== prev.theme) {
          setManualThemeOverride(undefined);
        }
        if (next.language !== prev.language) {
          setManualLocaleOverride(undefined);
        }
        void saveConfig(next)
          .then(async (saved) => {
            setConfig(saved);
            setHotkeyError(null);
            if (saved.history.enabled !== prevSnapshot.history.enabled) {
              const items = await getHistoryItems();
              setHistoryItems(items);
            }
            showToast(t("app.saved"));
          })
          .catch((err) => {
            setConfig(prevSnapshot);
            const conflict = parseHotkeyConflictError(err);
            if (conflict) {
              setHotkeyError(conflict);
              const actionName = t(HOTKEY_ACTION_LABEL_KEYS[conflict.action]);
              const shortcut =
                formatHotkeyDisplay(conflict.accelerator, effectivePlatform) ||
                conflict.accelerator;
              if (conflict.kind === "occupied") {
                showToast(
                  t("hotkeys.errorOccupiedBanner", {
                    action: actionName,
                    shortcut,
                  }),
                );
              } else if (conflict.kind === "duplicate" && conflict.conflicting_action) {
                showToast(
                  t("hotkeys.errorDuplicateBanner", {
                    action: actionName,
                    shortcut,
                    other: t(HOTKEY_ACTION_LABEL_KEYS[conflict.conflicting_action]),
                  }),
                );
              } else {
                showToast(
                  t("hotkeys.errorInvalidBanner", {
                    action: actionName,
                    shortcut,
                  }),
                );
              }
              return;
            }
            const reason = err instanceof Error ? err.message : String(err);
            showToast(t("app.saveError", { reason }));
          });
        return next;
      });
    },
    [effectivePlatform, showToast, t],
  );

  const handleToggleThemeQuick = useCallback(() => {
    const nextTheme: ResolvedTheme = effectiveTheme === "dark" ? "light" : "dark";
    setManualThemeOverride(nextTheme);
    if (config) {
      handleUpdateConfig((prev) => ({ ...prev, theme: nextTheme }));
    }
  }, [config, effectiveTheme, handleUpdateConfig]);

  const handleToggleLocaleQuick = useCallback(() => {
    const nextLocale: ResolvedLocale = effectiveLocale === "zh-CN" ? "en" : "zh-CN";
    setManualLocaleOverride(nextLocale);
    if (config) {
      handleUpdateConfig((prev) => ({ ...prev, language: nextLocale }));
    }
  }, [config, effectiveLocale, handleUpdateConfig]);

  const handleQuickCapture = useCallback(() => {
    void triggerCapture().then(() => {
      showToast(t("titlebar.captureTriggered"));
    });
  }, [showToast, t]);

  const handleQuickPin = useCallback(() => {
    void triggerPinClipboard().then(async () => {
      await refreshTelemetry();
      showToast(t("titlebar.pinTriggered"));
    });
  }, [refreshTelemetry, showToast, t]);

  const handleRefreshPermissions = useCallback(() => {
    void checkPermissions().then((perms) => {
      setPermissions(perms);
      showToast(t("general.permissionsRefreshed"));
    });
  }, [showToast, t]);

  const handleRequestPermission = useCallback(
    (kind: PermissionKind) => {
      void requestPermission(kind)
        .then((perms) => {
          setPermissions(perms);
          showToast(t("general.permOpeningSettings"));
        })
        .catch(() => {
          showToast(t("general.permOpeningSettings"));
        });
    },
    [showToast, t],
  );

  const handleOpenPermissionSettings = useCallback(
    (kind: PermissionKind) => {
      void openPermissionSettings(kind).then(() => {
        showToast(t("general.permOpeningSettings"));
      });
    },
    [showToast, t],
  );

  const handleRevealApp = useCallback(() => {
    void revealAppInFinder().then(() => {
      showToast(t("general.permRevealedApp"));
    });
  }, [showToast, t]);

  const handleRelaunchApp = useCallback(() => {
    showToast(t("general.permRelaunching"));
    void relaunchApp();
  }, [showToast, t]);

  const prevUpdatePhaseRef = useRef<string | null>(null);

  const handleCheckUpdates = useCallback(() => {
    void checkForUpdates()
      .then((next) => {
        setUpdateStatus(next);
        if (next.phase === "up_to_date") {
          showToast(t("general.updatesUpToDateToast"));
        } else if (next.phase === "available" && next.latest_version) {
          showToast(
            t("general.updatesAvailableToast", { version: next.latest_version }),
          );
        }
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        showToast(msg);
      });
  }, [showToast, t]);

  const handleInstallUpdate = useCallback(() => {
    void installUpdate()
      .then((next) => {
        setUpdateStatus(next);
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        showToast(msg);
      });
  }, [showToast]);

  const handleCancelUpdate = useCallback(() => {
    void cancelUpdateDownload()
      .then((next) => {
        setUpdateStatus(next);
        showToast(t("general.updatesCancelledToast"));
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        showToast(msg);
      });
  }, [showToast, t]);

  const handleOpenReleases = useCallback(() => {
    void openReleasesPage();
  }, []);

  const prevOcrModelPhaseRef = useRef<string | null>(null);

  const handleDownloadOcrModels = useCallback(() => {
    void downloadOcrModels()
      .then((next) => {
        setOcrModelStatus(next);
        if (next.phase === "installed") {
          showToast(t("ocrScroll.modelInstalledToast"));
        }
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        showToast(msg);
      });
  }, [showToast, t]);

  const handleRemoveOcrModels = useCallback(() => {
    void removeOcrModels()
      .then((next) => {
        setOcrModelStatus(next);
        showToast(t("ocrScroll.modelRemovedToast"));
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        showToast(msg);
      });
  }, [showToast, t]);

  useEffect(() => {
    const phase = ocrModelStatus?.phase;
    const prevPhase = prevOcrModelPhaseRef.current;
    prevOcrModelPhaseRef.current = phase ?? null;

    if (prevPhase === "downloading" && phase === "installed") {
      showToast(t("ocrScroll.modelInstalledToast"));
    }

    if (phase !== "downloading") {
      return;
    }
    const id = window.setInterval(() => {
      void getOcrModelStatus()
        .then((next) => setOcrModelStatus(next))
        .catch(() => {});
    }, 350);
    return () => window.clearInterval(id);
  }, [ocrModelStatus?.phase, showToast, t]);

  useEffect(() => {
    const phase = updateStatus?.phase;
    const prevPhase = prevUpdatePhaseRef.current;
    prevUpdatePhaseRef.current = phase ?? null;

    if (prevPhase === "checking" && phase === "up_to_date") {
      showToast(t("general.updatesUpToDateToast"));
    } else if (
      prevPhase === "checking" &&
      phase === "available" &&
      updateStatus?.latest_version
    ) {
      showToast(
        t("general.updatesAvailableToast", { version: updateStatus.latest_version }),
      );
    }

    if (
      phase !== "checking" &&
      phase !== "downloading" &&
      phase !== "installing"
    ) {
      return;
    }
    const id = window.setInterval(() => {
      void getUpdateStatus()
        .then((next) => setUpdateStatus(next))
        .catch(() => {});
    }, 350);
    return () => window.clearInterval(id);
  }, [updateStatus?.phase, updateStatus?.latest_version, showToast, t]);

  // Auto-refresh macOS permissions whenever the user returns from System Settings,
  // and honor parent-dispatched `pinex:navigate` focus requests (e.g., capture-blocked guide).
  useEffect(() => {
    const silentRefreshPerms = () => {
      void checkPermissions()
        .then((perms) => setPermissions(perms))
        .catch(() => {});
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        silentRefreshPerms();
      }
    };
    const onNavigate = (event: Event) => {
      const detail = (event as CustomEvent<{ tab?: SettingsTabId; guide?: string }>).detail;
      if (detail?.tab) {
        setActiveTab(detail.tab);
      }
      if (detail?.guide === "permissions") {
        setHighlightPermissions(true);
        silentRefreshPerms();
      }
    };

    window.addEventListener("focus", silentRefreshPerms);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("pinex:navigate", onNavigate);
    return () => {
      window.removeEventListener("focus", silentRefreshPerms);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("pinex:navigate", onNavigate);
    };
  }, []);

  const handleClearHistory = useCallback(() => {
    void clearHistory().then(() => {
      setHistoryItems([]);
      showToast(t("outputPalex.historyCleared"));
    });
  }, [showToast, t]);

  const handleRefreshHistory = useCallback(() => {
    void getHistoryItems()
      .then((items) => {
        setHistoryItems(items);
        showToast(t("outputPalex.historyRefreshed"));
      })
      .catch((err) => {
        const reason = err instanceof Error ? err.message : String(err);
        showToast(t("outputPalex.historyActionFailedToast", { reason }));
      });
  }, [showToast, t]);

  const handleCopyHistoryOriginal = useCallback(
    async (item: HistoryItem) => {
      try {
        const res = await copyHistoryOriginal(item.id);
        showToast(
          t("outputPalex.historyCopiedToast", {
            width: res.width,
            height: res.height,
          }),
        );
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        showToast(t("outputPalex.historyActionFailedToast", { reason }));
        const latest = await getHistoryItems().catch(() => null);
        if (latest) {
          setHistoryItems(latest);
        }
      }
    },
    [showToast, t],
  );

  const handlePinHistoryOriginal = useCallback(
    async (item: HistoryItem) => {
      try {
        const res = await pinHistoryOriginal(item.id);
        await refreshTelemetry();
        showToast(
          t("outputPalex.historyPinnedToast", {
            width: res.width,
            height: res.height,
          }),
        );
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        showToast(t("outputPalex.historyActionFailedToast", { reason }));
        const latest = await getHistoryItems().catch(() => null);
        if (latest) {
          setHistoryItems(latest);
        }
      }
    },
    [refreshTelemetry, showToast, t],
  );

  const handleRevealHistoryItem = useCallback(
    async (item: HistoryItem) => {
      try {
        await revealHistoryItem(item.id);
        showToast(t("outputPalex.historyRevealedToast"));
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        showToast(t("outputPalex.historyActionFailedToast", { reason }));
        const latest = await getHistoryItems().catch(() => null);
        if (latest) {
          setHistoryItems(latest);
        }
      }
    },
    [showToast, t],
  );

  const handleSaveHistoryItemAs = useCallback(
    async (item: HistoryItem) => {
      try {
        const res = await saveHistoryItemAs(item.id);
        if (!res) {
          showToast(t("outputPalex.historySaveAsCancelledToast"));
          return;
        }
        const latest = await getHistoryItems().catch(() => null);
        if (latest) {
          setHistoryItems(latest);
        }
        showToast(
          t("outputPalex.historySavedAsToast", {
            format: res.format.toUpperCase(),
            path: res.path,
          }),
        );
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        showToast(t("outputPalex.historyActionFailedToast", { reason }));
      }
    },
    [showToast, t],
  );

  const handleReleaseIdleCaches = useCallback(() => {
    void releaseIdlePinCaches().then(async (mem) => {
      setMemory(mem);
      const activePins = await listActivePins();
      setPins(activePins);
      showToast(t("memory.releasedToast"));
    });
  }, [showToast, t]);

  const handleCloseAllPins = useCallback(() => {
    void closeAllPins().then(async (count) => {
      await refreshTelemetry();
      showToast(t("memory.closedPinsToast", { count }));
    });
  }, [refreshTelemetry, showToast, t]);

  const handleCloseWindow = useCallback(() => {
    if (isTauriRuntime()) {
      void closeSettingsWindow();
    } else {
      showToast(t("titlebar.closePreviewNote"));
    }
  }, [showToast, t]);

  const activeTabTitle = t(TAB_TITLE_KEYS[activeTab]);
  const isMac = effectivePlatform === "macos";
  const hasReadyView = !loading && !loadError && Boolean(config);

  return (
    <div className="app-shell ui-mica-backdrop">
      <a href="#main-content-heading" className="skip-link">
        {t("app.skipToContent")}
      </a>

      <TitleBar
        t={t}
        platform={effectivePlatform}
        theme={effectiveTheme}
        locale={effectiveLocale}
        activeTabTitle={activeTabTitle}
        renderHeading={isMac && hasReadyView}
        onQuickCapture={handleQuickCapture}
        onQuickPin={handleQuickPin}
        onToggleTheme={handleToggleThemeQuick}
        onToggleLocale={handleToggleLocaleQuick}
        onCloseWindow={handleCloseWindow}
      />

      <Sidebar
        activeTab={activeTab}
        onSelectTab={setActiveTab}
        t={t}
        platform={effectivePlatform}
        platformInfo={platformInfo}
        memory={memory}
      />

      <main className="app-canvas">
        {loading ? (
          <div className="state-center">
            <progress aria-label={t("app.loading")} />
            <span>{t("app.loading")}</span>
          </div>
        ) : loadError || !config ? (
          <div className="state-center" role="alert">
            <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
              {t("app.loadErrorTitle")}
            </h1>
            <p className="pane-desc">{loadError ?? ""}</p>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void loadAllData()}
            >
              {t("app.loadErrorRetry")}
            </button>
          </div>
        ) : (
          <div className="canvas-scroll">
            {activeTab === "general" ? (
              <GeneralView
                config={config}
                platform={effectivePlatform}
                platformInfo={platformInfo}
                permissions={permissions}
                updateStatus={updateStatus}
                previewMode={previewMode}
                highlightPermissions={highlightPermissions}
                t={t}
                onUpdateConfig={handleUpdateConfig}
                onRefreshPermissions={handleRefreshPermissions}
                onRequestPermission={handleRequestPermission}
                onOpenPermissionSettings={handleOpenPermissionSettings}
                onRevealApp={handleRevealApp}
                onRelaunchApp={handleRelaunchApp}
                onCheckUpdates={handleCheckUpdates}
                onInstallUpdate={handleInstallUpdate}
                onCancelUpdate={handleCancelUpdate}
                onOpenReleases={handleOpenReleases}
                onNotify={showToast}
              />
            ) : null}

            {activeTab === "hotkeys" ? (
              <HotkeysView
                config={config}
                platform={effectivePlatform}
                hotkeyError={hotkeyError}
                t={t}
                onUpdateConfig={handleUpdateConfig}
                onNotify={showToast}
              />
            ) : null}

            {activeTab === "capture-pin" ? (
              <CapturePinView
                config={config}
                platform={effectivePlatform}
                t={t}
                onUpdateConfig={handleUpdateConfig}
              />
            ) : null}

            {activeTab === "output-palex" ? (
              <OutputPalexView
                config={config}
                platform={effectivePlatform}
                locale={effectiveLocale}
                historyItems={historyItems}
                t={t}
                onUpdateConfig={handleUpdateConfig}
                onRefreshHistory={handleRefreshHistory}
                onClearHistory={handleClearHistory}
                onCopyHistoryOriginal={handleCopyHistoryOriginal}
                onPinHistoryOriginal={handlePinHistoryOriginal}
                onRevealHistoryItem={handleRevealHistoryItem}
                onSaveHistoryItemAs={handleSaveHistoryItemAs}
              />
            ) : null}

            {activeTab === "ocr-scroll" ? (
              <OcrScrollView
                config={config}
                platform={effectivePlatform}
                ocrModelStatus={ocrModelStatus}
                t={t}
                onUpdateConfig={handleUpdateConfig}
                onDownloadOcrModels={handleDownloadOcrModels}
                onRemoveOcrModels={handleRemoveOcrModels}
              />
            ) : null}

            {activeTab === "recording" ? (
              <RecordingView
                config={config}
                platform={effectivePlatform}
                t={t}
                onUpdateConfig={handleUpdateConfig}
              />
            ) : null}

            {activeTab === "memory" ? (
              <MemoryView
                memory={memory}
                pins={pins}
                platform={effectivePlatform}
                t={t}
                onRefresh={() => {
                  void refreshTelemetry().then(() => {
                    showToast(t("memory.refreshed"));
                  });
                }}
                onReleaseIdleCaches={handleReleaseIdleCaches}
                onCloseAllPins={handleCloseAllPins}
                onCloseSettingsWindow={handleCloseWindow}
              />
            ) : null}
          </div>
        )}
      </main>

      <div className="toast-container" aria-live="polite" aria-atomic="true">
        {toast ? <div className="toast-pill">{toast}</div> : null}
      </div>
    </div>
  );
}
export default App;
