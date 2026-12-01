import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type {
  AppConfig,
  HistoryItem,
  HotkeyActionKey,
  HotkeyConflictError,
  MemorySnapshot,
  PermissionKind,
  PermissionStatus,
  PinSummary,
  PlatformInfo,
  PlatformOs,
  SaveAsResult,
  SettingsTabId,
  TrayStatusDto,
  UpdateStatusDto,
} from "../types/ipc";
import {
  canonicalAcceleratorForPlatform,
  getDefaultHotkeys,
  resolveQueryOverrides,
} from "./format";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && typeof window.__TAURI_INTERNALS__ !== "undefined";
}

function detectBrowserPlatform(): PlatformOs {
  if (typeof navigator === "undefined") {
    return "macos";
  }
  const ua = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`.toLowerCase();
  return ua.includes("win") ? "windows" : "macos";
}

function resolveMockPlatform(explicit?: PlatformOs): PlatformOs {
  if (explicit) {
    return explicit;
  }
  if (typeof window !== "undefined") {
    const override = resolveQueryOverrides(window.location.search).platform;
    if (override) {
      return override;
    }
  }
  return detectBrowserPlatform();
}

function buildMockPlatformInfo(os: PlatformOs): PlatformInfo {
  const isMac = os === "macos";
  return {
    os,
    arch: isMac ? "aarch64" : "x86_64",
    app_version: "0.1.3",
    portable_mode: false,
    data_dir: isMac
      ? "~/Library/Application Support/io.github.nexusyyan.pinex"
      : "C:\\Users\\demo\\AppData\\Roaming\\pinex",
  };
}

function buildMockHistoryItems(os: PlatformOs): HistoryItem[] {
  const isMac = os === "macos";
  return [
    {
      id: "hist-01",
      created_at_ms: Date.now() - 4 * 60 * 1000,
      width: 1920,
      height: 1080,
      format: "webp",
      file_size_bytes: 482_304,
      thumbnail_path: isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex/history/hist-01.webp"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex\\history\\hist-01.webp",
      saved_path: isMac
        ? "~/Pictures/pinex/pinex_20261128_194800.png"
        : "C:\\Users\\demo\\Pictures\\pinex\\pinex_20261128_194800.png",
      label: "capture",
    },
    {
      id: "hist-02",
      created_at_ms: Date.now() - 28 * 60 * 1000,
      width: 1120,
      height: 4680,
      format: "webp",
      file_size_bytes: 1_248_910,
      thumbnail_path: isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex/history/hist-02.webp"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex\\history\\hist-02.webp",
      saved_path: isMac
        ? "~/Pictures/pinex/pinex_20261128_192412.png"
        : "C:\\Users\\demo\\Pictures\\pinex\\pinex_20261128_192412.png",
      label: "scroll",
    },
  ];
}

export function createDefaultConfig(platform: PlatformOs = "macos"): AppConfig {
  return {
    language: "auto",
    theme: "system",
    launch_at_login: false,
    auto_check_updates: true,
    hotkeys: getDefaultHotkeys(platform),
    capture: {
      window_snap: true,
      element_snap: false,
      magnifier_format: "hex",
      copy_on_finish: true,
    },
    pin: {
      default_opacity: 1.0,
      scroll_action: "zoom",
      double_click_action: "close",
      compress_idle_after_secs: 30,
      show_shadow: true,
    },
    output: {
      save_dir: null,
      filename_template: "pinex_{yyyy}{MM}{dd}_{HH}{mm}{ss}",
      format: "png",
      jpeg_quality: 90,
      palex_compatible_clipboard: true,
    },
    history: {
      enabled: false,
      max_items: 30,
      max_disk_mb: 64,
    },
    ocr: {
      preferred_languages: ["zh-Hans", "en-US"],
      worker_idle_ttl_secs: 15,
      detect_qr: true,
    },
    scroll: {
      mode: "manual",
    },
    record: {
      format: "mp4",
      fps: 30,
      max_duration_secs: 300,
    },
  };
}

export function normalizeAppConfig(
  raw: Partial<AppConfig> | null | undefined,
  platform: PlatformOs = "macos",
): AppConfig {
  const defaults = createDefaultConfig(platform);
  if (!raw) {
    return defaults;
  }
  return {
    language: raw.language ?? defaults.language,
    theme: raw.theme ?? defaults.theme,
    launch_at_login: raw.launch_at_login ?? defaults.launch_at_login,
    auto_check_updates: raw.auto_check_updates ?? defaults.auto_check_updates,
    hotkeys: {
      ...defaults.hotkeys,
      ...(raw.hotkeys ?? {}),
    },
    capture: {
      ...defaults.capture,
      ...(raw.capture ?? {}),
    },
    pin: {
      ...defaults.pin,
      ...(raw.pin ?? {}),
    },
    output: {
      ...defaults.output,
      ...(raw.output ?? {}),
    },
    history: {
      ...defaults.history,
      ...(raw.history ?? {}),
    },
    ocr: {
      ...defaults.ocr,
      ...(raw.ocr ?? {}),
      preferred_languages:
        raw.ocr?.preferred_languages && raw.ocr.preferred_languages.length > 0
          ? [...raw.ocr.preferred_languages]
          : [...defaults.ocr.preferred_languages],
    },
    scroll: {
      ...defaults.scroll,
      ...(raw.scroll ?? {}),
    },
    record: {
      ...defaults.record,
      ...(raw.record ?? {}),
    },
  };
}

interface MockState {
  config: AppConfig;
  configDirty: boolean;
  pins: PinSummary[];
  history: HistoryItem[];
  historyCleared: boolean;
  permissions: PermissionStatus;
  permissionsDirty: boolean;
  platform: PlatformInfo;
  rssBytes: number;
  virtualBytes: number;
  liveBufferBytes: number;
  ocrWorkerRunning: boolean;
  recordWorkerRunning: boolean;
  updateStatus: UpdateStatusDto;
  updateDirty: boolean;
  occupiedHotkeys: Set<string>;
  nextMockSaveAsResult: SaveAsResult | null | undefined;
}

function resolveInitialMockUpdate(): UpdateStatusDto {
  const base: UpdateStatusDto = {
    phase: "idle",
    current_version: "0.1.3",
    latest_version: null,
    release_notes: null,
    published_at: null,
    downloaded_bytes: 0,
    total_bytes: null,
    error: null,
    checked_at_ms: null,
    can_install_in_app: true,
  };
  if (typeof window !== "undefined") {
    const override = resolveQueryOverrides(window.location.search).update;
    if (override === "available") {
      return {
        ...base,
        phase: "available",
        latest_version: "0.2.0",
        release_notes:
          "Faster multi-monitor Retina snapping, native Windows scroll capture HUD, and signed one-click updates.",
        published_at: "2026-12-01T00:00:00Z",
        checked_at_ms: Date.now(),
      };
    }
    if (override === "downloading") {
      return {
        ...base,
        phase: "downloading",
        latest_version: "0.2.0",
        downloaded_bytes: 5_242_880,
        total_bytes: 8_388_608,
        checked_at_ms: Date.now(),
      };
    }
    if (override === "up_to_date") {
      return {
        ...base,
        phase: "up_to_date",
        checked_at_ms: Date.now(),
      };
    }
  }
  return base;
}

function resolveMockPermissions(): PermissionStatus {
  if (typeof window !== "undefined") {
    const overrides = resolveQueryOverrides(window.location.search);
    if (overrides.guide === "permissions") {
      return {
        screen_recording: false,
        accessibility: false,
      };
    }
  }
  return {
    screen_recording: true,
    accessibility: false,
  };
}

function createInitialMockState(): MockState {
  const os = resolveMockPlatform();
  return {
    config: createDefaultConfig(os),
    configDirty: false,
    pins: [
      {
        id: 1,
        width: 1280,
        height: 720,
        x: 160,
        y: 120,
        scale: 1.0,
        opacity: 1.0,
        rotation: 0,
        flip_h: false,
        flip_v: false,
        click_through: false,
        collapsed: false,
        compressed: false,
        memory_bytes: 3_686_400,
      },
      {
        id: 2,
        width: 840,
        height: 520,
        x: 520,
        y: 260,
        scale: 0.85,
        opacity: 0.92,
        rotation: 0,
        flip_h: false,
        flip_v: false,
        click_through: true,
        collapsed: false,
        compressed: true,
        memory_bytes: 214_820,
      },
    ],
    history: buildMockHistoryItems(os),
    historyCleared: false,
    permissions: resolveMockPermissions(),
    permissionsDirty: false,
    platform: buildMockPlatformInfo(os),
    rssBytes: 14_889_780,
    virtualBytes: 428_867_584,
    liveBufferBytes: 0,
    ocrWorkerRunning: false,
    recordWorkerRunning: false,
    updateStatus: resolveInitialMockUpdate(),
    updateDirty: false,
    occupiedHotkeys: new Set<string>(),
    nextMockSaveAsResult: undefined,
  };
}

let mockState: MockState = createInitialMockState();

export function resetMockIpcState(): void {
  mockState = createInitialMockState();
}

export function setMockOccupiedHotkeys(
  accelerators: string[],
  platform?: PlatformOs,
): void {
  const os = resolveMockPlatform(platform);
  mockState.occupiedHotkeys = new Set(
    accelerators
      .map((accel) => canonicalAcceleratorForPlatform(accel, os))
      .filter(Boolean),
  );
}

export function setMockNextSaveAsResult(result: SaveAsResult | null | undefined): void {
  mockState.nextMockSaveAsResult = result;
}

function buildMockMemorySnapshot(): MemorySnapshot {
  const pinPixelBytes = mockState.pins.reduce((sum, pin) => sum + pin.memory_bytes, 0);
  return {
    rss_bytes: mockState.rssBytes + pinPixelBytes,
    virtual_bytes: mockState.virtualBytes,
    active_pins: mockState.pins.length,
    pin_pixel_bytes: pinPixelBytes,
    live_buffer_bytes: mockState.liveBufferBytes,
    ocr_worker_running: mockState.ocrWorkerRunning,
    record_worker_running: mockState.recordWorkerRunning,
    settings_webview_open: true,
  };
}

export async function getConfig(platformHint?: PlatformOs): Promise<AppConfig> {
  const effectiveOs = resolveMockPlatform(platformHint);
  if (isTauriRuntime()) {
    const raw = await invoke<Partial<AppConfig>>("get_config");
    return normalizeAppConfig(raw, effectiveOs);
  }
  if (!mockState.configDirty) {
    mockState.config = createDefaultConfig(effectiveOs);
  }
  return structuredClone(mockState.config);
}

export async function saveConfig(config: AppConfig): Promise<AppConfig> {
  if (isTauriRuntime()) {
    const saved = await invoke<Partial<AppConfig>>("save_config", { config });
    return normalizeAppConfig(
      {
        ...saved,
        scroll: saved.scroll ?? config.scroll,
      },
      mockState.platform.os,
    );
  }

  const effectiveOs = resolveMockPlatform();
  const prevHotkeys = mockState.config.hotkeys;
  const hotkeyKeys = Object.keys(config.hotkeys) as HotkeyActionKey[];
  const hotkeysChanged = hotkeyKeys.some(
    (key) =>
      canonicalAcceleratorForPlatform(config.hotkeys[key], effectiveOs) !==
      canonicalAcceleratorForPlatform(prevHotkeys[key], effectiveOs),
  );

  if (hotkeysChanged) {
    const seen = new Map<string, { action: HotkeyActionKey; changed: boolean }>();
    for (const action of hotkeyKeys) {
      const raw = config.hotkeys[action].trim();
      if (!raw) {
        continue;
      }
      const norm = canonicalAcceleratorForPlatform(raw, effectiveOs);
      const changed =
        norm !== canonicalAcceleratorForPlatform(prevHotkeys[action], effectiveOs);
      const existing = seen.get(norm);
      if (existing) {
        const offending = changed && !existing.changed ? action : existing.changed && !changed ? existing.action : action;
        const other = offending === action ? existing.action : action;
        const err: HotkeyConflictError = {
          code: "hotkey_conflict",
          kind: "duplicate",
          action: offending,
          accelerator: raw,
          conflicting_action: other,
          message: `shortcut '${raw}' for '${offending}' duplicates '${other}'`,
        };
        throw new Error(JSON.stringify(err));
      }
      seen.set(norm, { action, changed });
    }

    // Check occupied shortcuts (prioritizing changed entries).
    const sorted = [...seen.entries()].sort((a, b) => Number(b[1].changed) - Number(a[1].changed));
    for (const [norm, info] of sorted) {
      if (mockState.occupiedHotkeys.has(norm)) {
        const raw = config.hotkeys[info.action].trim();
        const err: HotkeyConflictError = {
          code: "hotkey_conflict",
          kind: "occupied",
          action: info.action,
          accelerator: raw,
          conflicting_action: null,
          message: `shortcut '${raw}' for '${info.action}' is already registered by another application`,
        };
        throw new Error(JSON.stringify(err));
      }
    }
  }

  mockState.config = structuredClone(config);
  mockState.configDirty = true;
  return structuredClone(mockState.config);
}

export async function getMemoryStats(): Promise<MemorySnapshot> {
  if (isTauriRuntime()) {
    return await invoke<MemorySnapshot>("get_memory_stats");
  }
  return buildMockMemorySnapshot();
}

export async function listActivePins(): Promise<PinSummary[]> {
  if (isTauriRuntime()) {
    return await invoke<PinSummary[]>("list_active_pins");
  }
  return structuredClone(mockState.pins);
}

export async function closeAllPins(): Promise<number> {
  if (isTauriRuntime()) {
    return await invoke<number>("close_all_pins");
  }
  const closed = mockState.pins.length;
  mockState.pins = [];
  return closed;
}

export async function releaseIdlePinCaches(): Promise<MemorySnapshot> {
  if (isTauriRuntime()) {
    return await invoke<MemorySnapshot>("release_idle_pin_caches");
  }
  mockState.pins = mockState.pins.map((pin) => {
    if (pin.compressed) {
      return pin;
    }
    return {
      ...pin,
      compressed: true,
      memory_bytes: Math.max(98_304, Math.round(pin.memory_bytes * 0.08)),
    };
  });
  return buildMockMemorySnapshot();
}

export async function getHistoryItems(): Promise<HistoryItem[]> {
  if (isTauriRuntime()) {
    return await invoke<HistoryItem[]>("get_history_items");
  }
  if (!mockState.config.history.enabled || mockState.historyCleared) {
    return [];
  }
  const os = resolveMockPlatform();
  if (mockState.platform.os !== os) {
    mockState.history = buildMockHistoryItems(os);
  }
  return structuredClone(mockState.history);
}

export async function savePinAs(pinId: number): Promise<SaveAsResult | null> {
  if (isTauriRuntime()) {
    return await invoke<SaveAsResult | null>("save_pin_as", { pinId });
  }
  if (mockState.nextMockSaveAsResult !== undefined) {
    const res = mockState.nextMockSaveAsResult;
    mockState.nextMockSaveAsResult = undefined;
    return res;
  }
  const isMac = resolveMockPlatform() === "macos";
  return {
    path: isMac
      ? `~/Desktop/pin_${pinId}.jpg`
      : `C:\\Users\\demo\\Desktop\\pin_${pinId}.jpg`,
    format: "jpeg",
    bytes_written: 256_000,
  };
}

export async function saveClipboardAs(): Promise<SaveAsResult | null> {
  if (isTauriRuntime()) {
    return await invoke<SaveAsResult | null>("save_clipboard_as");
  }
  if (mockState.nextMockSaveAsResult !== undefined) {
    const res = mockState.nextMockSaveAsResult;
    mockState.nextMockSaveAsResult = undefined;
    return res;
  }
  const isMac = resolveMockPlatform() === "macos";
  return {
    path: isMac
      ? "~/Desktop/clipboard_export.jpg"
      : "C:\\Users\\demo\\Desktop\\clipboard_export.jpg",
    format: "jpeg",
    bytes_written: 198_400,
  };
}

export async function clearHistory(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("clear_history");
    return;
  }
  mockState.history = [];
  mockState.historyCleared = true;
}

export async function getPlatformInfo(): Promise<PlatformInfo> {
  if (isTauriRuntime()) {
    return await invoke<PlatformInfo>("get_platform_info");
  }
  const os = resolveMockPlatform();
  mockState.platform = buildMockPlatformInfo(os);
  return structuredClone(mockState.platform);
}

export async function checkPermissions(): Promise<PermissionStatus> {
  if (isTauriRuntime()) {
    return await invoke<PermissionStatus>("check_permissions");
  }
  if (!mockState.permissionsDirty) {
    mockState.permissions = resolveMockPermissions();
  }
  return structuredClone(mockState.permissions);
}

export async function requestPermission(
  kind: PermissionKind,
): Promise<PermissionStatus> {
  if (isTauriRuntime()) {
    return await invoke<PermissionStatus>("request_permission", { kind });
  }
  if (!mockState.permissionsDirty) {
    mockState.permissions = resolveMockPermissions();
  }
  if (kind === "screen_recording") {
    mockState.permissions.screen_recording = true;
  } else {
    mockState.permissions.accessibility = true;
  }
  mockState.permissionsDirty = true;
  return structuredClone(mockState.permissions);
}

export async function openPermissionSettings(kind: PermissionKind): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("open_permission_settings", { kind });
  }
}

export async function revealAppInFinder(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("reveal_app_in_finder");
  }
}

export async function relaunchApp(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("relaunch_app");
  }
}

export async function getTrayStatus(): Promise<TrayStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<TrayStatusDto>("get_tray_status");
  }
  const os = resolveMockPlatform();
  const platform = buildMockPlatformInfo(os);
  if (!mockState.permissionsDirty) {
    mockState.permissions = resolveMockPermissions();
  }
  if (!mockState.updateDirty) {
    mockState.updateStatus = resolveInitialMockUpdate();
  }
  return {
    memory: buildMockMemorySnapshot(),
    permissions: structuredClone(mockState.permissions),
    recording: mockState.recordWorkerRunning,
    all_pins_click_through:
      mockState.pins.length > 0 && mockState.pins.every((p) => p.click_through),
    platform,
    available_update_version:
      mockState.updateStatus.phase === "available"
        ? mockState.updateStatus.latest_version
        : null,
  };
}

export async function getUpdateStatus(): Promise<UpdateStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<UpdateStatusDto>("get_update_status");
  }
  if (!mockState.updateDirty) {
    mockState.updateStatus = resolveInitialMockUpdate();
  }
  return structuredClone(mockState.updateStatus);
}

export async function checkForUpdates(): Promise<UpdateStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<UpdateStatusDto>("check_for_updates");
  }
  mockState.updateDirty = true;
  if (mockState.updateStatus.phase === "available") {
    mockState.updateStatus = {
      ...mockState.updateStatus,
      checked_at_ms: Date.now(),
    };
    return structuredClone(mockState.updateStatus);
  }
  mockState.updateStatus = {
    ...mockState.updateStatus,
    phase: "up_to_date",
    error: null,
    checked_at_ms: Date.now(),
  };
  return structuredClone(mockState.updateStatus);
}

export async function installUpdate(): Promise<UpdateStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<UpdateStatusDto>("install_update");
  }
  mockState.updateDirty = true;
  mockState.updateStatus = {
    ...mockState.updateStatus,
    phase: "downloading",
    downloaded_bytes: 5_242_880,
    total_bytes: 8_388_608,
    error: null,
  };
  return structuredClone(mockState.updateStatus);
}

export async function openReleasesPage(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("open_releases_page");
  } else if (typeof window !== "undefined") {
    window.open("https://github.com/Nexusyyan/pinex/releases", "_blank", "noopener,noreferrer");
  }
}

export async function triggerScrollCapture(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("trigger_scroll_capture");
  }
}

export async function toggleRecording(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("toggle_recording");
    return;
  }
  mockState.recordWorkerRunning = !mockState.recordWorkerRunning;
}

export async function toggleAllPinsClickthrough(): Promise<boolean> {
  if (isTauriRuntime()) {
    return await invoke<boolean>("toggle_all_pins_clickthrough");
  }
  const next = !(
    mockState.pins.length > 0 && mockState.pins.every((p) => p.click_through)
  );
  mockState.pins = mockState.pins.map((p) => ({ ...p, click_through: next }));
  return next;
}

export async function openSettingsSection(
  section?: SettingsTabId,
  guide?: "permissions",
): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("open_settings_section", {
      section: section ?? null,
      guide: guide ?? null,
    });
  }
}

export async function hideTrayPopup(): Promise<void> {
  if (isTauriRuntime()) {
    try {
      await invoke<void>("hide_tray_popup");
    } catch {
      await getCurrentWindow().close();
    }
  }
}

export async function quitApp(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("quit_app");
  }
}

export async function triggerCapture(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("trigger_capture");
    return;
  }
  mockState.liveBufferBytes = 0;
}

export async function triggerPinClipboard(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("trigger_pin_clipboard");
    return;
  }
  const nextId =
    mockState.pins.reduce(
      (maxId, pin) => (typeof pin.id === "number" ? Math.max(maxId, pin.id) : maxId),
      0,
    ) + 1;
  mockState.pins = [
    ...mockState.pins,
    {
      id: nextId,
      width: 640,
      height: 400,
      x: 200 + nextId * 24,
      y: 180 + nextId * 24,
      scale: 1.0,
      opacity: mockState.config.pin.default_opacity,
      rotation: 0,
      flip_h: false,
      flip_v: false,
      click_through: false,
      collapsed: false,
      compressed: false,
      memory_bytes: 1_024_000,
    },
  ];
}

export async function closeSettingsWindow(): Promise<void> {
  if (isTauriRuntime()) {
    try {
      await getCurrentWindow().close();
    } catch {
      await invoke<void>("close_settings_window");
    }
    return;
  }
}

export async function minimizeSettingsWindow(): Promise<void> {
  if (isTauriRuntime()) {
    await getCurrentWindow().minimize();
  }
}

export async function toggleMaximizeSettingsWindow(): Promise<void> {
  if (isTauriRuntime()) {
    await getCurrentWindow().toggleMaximize();
  }
}

export async function startSettingsWindowDrag(): Promise<void> {
  if (isTauriRuntime()) {
    await getCurrentWindow().startDragging();
  }
}
