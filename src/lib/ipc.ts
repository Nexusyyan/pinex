import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type {
  AppConfig,
  HistoryActionResult,
  HistoryItem,
  HistoryOriginalState,
  HistoryPreviewDto,
  HotkeyActionKey,
  HotkeyConflictError,
  MemorySnapshot,
  OcrModelStatusDto,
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
  const portable =
    typeof window !== "undefined" &&
    Boolean(resolveQueryOverrides(window.location.search).portable);
  return {
    os,
    arch: isMac ? "aarch64" : "x86_64",
    app_version: "0.1.10",
    portable_mode: portable,
    data_dir: portable
      ? isMac
        ? "./pinex-data"
        : "C:\\Pinex\\pinex-data"
      : isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex",
  };
}

function buildMockSvgDataUrl(
  bgStart: string,
  bgEnd: string,
  accent: string,
  badge: string,
  dims: string,
): string {
  const svg = [
    '<svg xmlns="http://www.w3.org/2000/svg" width="480" height="270" viewBox="0 0 480 270">',
    "<defs>",
    '<linearGradient id="g" x1="0" y1="0" x2="1" y2="1">',
    `<stop offset="0%" stop-color="${bgStart}"/>`,
    `<stop offset="100%" stop-color="${bgEnd}"/>`,
    "</linearGradient>",
    "</defs>",
    '<rect width="480" height="270" rx="8" fill="url(#g)"/>',
    '<rect x="28" y="24" width="424" height="222" rx="6" fill="rgba(255,255,255,0.08)" stroke="rgba(255,255,255,0.18)"/>',
    `<rect x="44" y="42" width="118" height="24" rx="4" fill="${accent}"/>`,
    `<text x="56" y="58" fill="#ffffff" font-family="system-ui,sans-serif" font-size="12" font-weight="600">${badge}</text>`,
    `<text x="44" y="128" fill="#f8fafc" font-family="monospace" font-size="22" font-weight="700">${dims}</text>`,
    '<rect x="44" y="152" width="220" height="10" rx="3" fill="rgba(255,255,255,0.22)"/>',
    '<rect x="44" y="172" width="160" height="10" rx="3" fill="rgba(255,255,255,0.14)"/>',
    '<rect x="44" y="192" width="280" height="10" rx="3" fill="rgba(255,255,255,0.14)"/>',
    "</svg>",
  ].join("");
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function buildMockHistoryItems(os: PlatformOs): HistoryItem[] {
  const isMac = os === "macos";
  return [
    {
      id: "hist-01",
      created_at_ms: Date.now() - 4 * 60 * 1000,
      width: 3840,
      height: 2160,
      format: "webp",
      file_size_bytes: 34_816,
      thumbnail_path: isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex/history/hist-01.webp"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex\\history\\hist-01.webp",
      saved_path: isMac
        ? "~/Pictures/pinex/pinex_20261201_194800.png"
        : "C:\\Users\\demo\\Pictures\\pinex\\pinex_20261201_194800.png",
      label: "capture",
      original_state: "original_available",
      original_format: "png",
      original_file_size_bytes: 2_845_120,
      thumbnail_available: true,
    },
    {
      id: "hist-02",
      created_at_ms: Date.now() - 18 * 60 * 1000,
      width: 1920,
      height: 1080,
      format: "webp",
      file_size_bytes: 21_440,
      thumbnail_path: isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex/history/hist-02.webp"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex\\history\\hist-02.webp",
      saved_path: null,
      label: "capture",
      original_state: "thumbnail_only",
      original_format: null,
      original_file_size_bytes: null,
      thumbnail_available: true,
    },
    {
      id: "hist-03",
      created_at_ms: Date.now() - 42 * 60 * 1000,
      width: 2560,
      height: 1440,
      format: "webp",
      file_size_bytes: 26_112,
      thumbnail_path: isMac
        ? "~/Library/Application Support/io.github.nexusyyan.pinex/history/hist-03.webp"
        : "C:\\Users\\demo\\AppData\\Roaming\\pinex\\history\\hist-03.webp",
      saved_path: isMac
        ? "~/Pictures/pinex/pinex_20261201_181500.jpg"
        : "C:\\Users\\demo\\Pictures\\pinex\\pinex_20261201_181500.jpg",
      label: "capture",
      original_state: "original_missing",
      original_format: "jpeg",
      original_file_size_bytes: null,
      thumbnail_available: true,
    },
  ];
}

function normalizeHistoryItem(raw: Partial<HistoryItem> & Pick<HistoryItem, "id">): HistoryItem {
  const hasSavedPath = Boolean(raw.saved_path && raw.saved_path.trim().length > 0);
  const inferredState: HistoryOriginalState =
    raw.original_state ?? (hasSavedPath ? "original_available" : "thumbnail_only");
  return {
    id: raw.id,
    created_at_ms: raw.created_at_ms ?? Date.now(),
    width: raw.width ?? 0,
    height: raw.height ?? 0,
    format: raw.format ?? "webp",
    file_size_bytes: raw.file_size_bytes ?? 0,
    thumbnail_path: raw.thumbnail_path ?? "",
    saved_path: raw.saved_path ?? null,
    label: raw.label ?? null,
    original_state: inferredState,
    original_format: raw.original_format ?? null,
    original_file_size_bytes: raw.original_file_size_bytes ?? null,
    thumbnail_available: raw.thumbnail_available ?? true,
  };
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
      engine: "auto",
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
  ocrModelStatus: OcrModelStatusDto;
  ocrModelDirty: boolean;
  occupiedHotkeys: Set<string>;
  lastCopiedHistoryId: string | null;
  lastRevealedHistoryId: string | null;
  nextMockSaveAsResult: SaveAsResult | null | undefined;
}

function resolveInitialMockUpdate(): UpdateStatusDto {
  const base: UpdateStatusDto = {
    phase: "idle",
    current_version: "0.1.10",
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

function resolveInitialMockOcrModel(os: PlatformOs): OcrModelStatusDto {
  const supported = os === "windows";
  const modelDir = supported
    ? "C:\\Users\\demo\\AppData\\Roaming\\pinex\\models\\ocr\\ppocr-v5"
    : "~/Library/Application Support/io.github.nexusyyan.pinex/models/ocr/ppocr-v5";
  const base: OcrModelStatusDto = {
    supported,
    phase: "not_installed",
    installed: false,
    installed_bytes: 0,
    downloaded_bytes: 0,
    total_bytes: null,
    current_file: null,
    error: null,
    model_dir: modelDir,
  };
  if (typeof window !== "undefined") {
    const override = resolveQueryOverrides(window.location.search).ocrModel;
    if (override === "installed") {
      return {
        ...base,
        phase: "installed",
        installed: true,
        installed_bytes: 40_740_000,
        downloaded_bytes: 40_740_000,
      };
    }
    if (override === "downloading") {
      return {
        ...base,
        phase: "downloading",
        downloaded_bytes: 21_500_000,
        total_bytes: 36_339_348,
        current_file: "ch_PP-OCRv5_rec_mobile.onnx",
      };
    }
    if (override === "error") {
      return {
        ...base,
        phase: "error",
        error: "SHA-256 verification failed: connection reset by peer",
      };
    }
  }
  return base;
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
    ocrModelStatus: resolveInitialMockOcrModel(os),
    ocrModelDirty: false,
    occupiedHotkeys: new Set<string>(),
    lastCopiedHistoryId: null,
    lastRevealedHistoryId: null,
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

export function markMockHistoryOriginalMissing(id: string): void {
  mockState.history = mockState.history.map((item) =>
    item.id === id
      ? {
          ...item,
          original_state: "original_missing",
          original_file_size_bytes: null,
        }
      : item,
  );
}

export function getMockLastCopiedHistoryId(): string | null {
  return mockState.lastCopiedHistoryId;
}

export function getMockLastRevealedHistoryId(): string | null {
  return mockState.lastRevealedHistoryId;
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
    const raw = await invoke<Array<Partial<HistoryItem> & Pick<HistoryItem, "id">>>(
      "get_history_items",
    );
    return raw.map(normalizeHistoryItem);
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

export async function getHistoryPreview(id: string): Promise<HistoryPreviewDto> {
  if (isTauriRuntime()) {
    const raw = await invoke<HistoryPreviewDto>("get_history_preview", { id });
    return {
      ...raw,
      entry: normalizeHistoryItem(raw.entry),
    };
  }
  const entry = mockState.history.find((item) => item.id === id);
  if (!entry) {
    throw new Error(`history entry '${id}' was not found`);
  }
  const palette =
    entry.original_state === "original_available"
      ? { bg1: "#0f2942", bg2: "#123f3c", accent: "#0f7b0f", badge: "ORIGINAL 4K" }
      : entry.original_state === "original_missing"
        ? { bg1: "#3a2510", bg2: "#1f242c", accent: "#9d5d00", badge: "MISSING FILE" }
        : { bg1: "#1f2937", bg2: "#111827", accent: "#0067c0", badge: "THUMBNAIL" };
  const previewW = 480;
  const previewH =
    entry.width > 0 ? Math.max(120, Math.round((previewW * entry.height) / entry.width)) : 270;
  return {
    entry: structuredClone(entry),
    data_url: entry.thumbnail_available
      ? buildMockSvgDataUrl(
          palette.bg1,
          palette.bg2,
          palette.accent,
          palette.badge,
          `${entry.width} x ${entry.height}`,
        )
      : null,
    preview_width: previewW,
    preview_height: previewH,
  };
}

export async function revealHistoryItem(id: string): Promise<void> {
  if (isTauriRuntime()) {
    await invoke<void>("reveal_history_item", { id });
    return;
  }
  const entry = mockState.history.find((item) => item.id === id);
  if (!entry) {
    throw new Error(`history entry '${id}' was not found`);
  }
  if (entry.original_state === "thumbnail_only") {
    throw new Error("history entry is thumbnail-only and has no saved original file");
  }
  if (entry.original_state === "original_missing") {
    throw new Error("original image file was moved or deleted from disk");
  }
  mockState.lastRevealedHistoryId = id;
}

export async function copyHistoryOriginal(id: string): Promise<HistoryActionResult> {
  if (isTauriRuntime()) {
    return await invoke<HistoryActionResult>("copy_history_original", { id });
  }
  const entry = mockState.history.find((item) => item.id === id);
  if (!entry) {
    throw new Error(`history entry '${id}' was not found`);
  }
  if (entry.original_state === "thumbnail_only") {
    throw new Error("history entry is thumbnail-only and has no saved original file");
  }
  if (entry.original_state === "original_missing") {
    throw new Error("original image file was moved or deleted from disk");
  }
  mockState.lastCopiedHistoryId = id;
  return {
    id: entry.id,
    width: entry.width,
    height: entry.height,
    pin_id: null,
    path: entry.saved_path ?? null,
  };
}

export async function pinHistoryOriginal(id: string): Promise<HistoryActionResult> {
  if (isTauriRuntime()) {
    return await invoke<HistoryActionResult>("pin_history_original", { id });
  }
  const entry = mockState.history.find((item) => item.id === id);
  if (!entry) {
    throw new Error(`history entry '${id}' was not found`);
  }
  if (entry.original_state === "thumbnail_only") {
    throw new Error("history entry is thumbnail-only and has no saved original file");
  }
  if (entry.original_state === "original_missing") {
    throw new Error("original image file was moved or deleted from disk");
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
      width: entry.width,
      height: entry.height,
      x: 180 + nextId * 24,
      y: 140 + nextId * 24,
      scale: 1.0,
      opacity: mockState.config.pin.default_opacity,
      rotation: 0,
      flip_h: false,
      flip_v: false,
      click_through: false,
      collapsed: false,
      compressed: false,
      memory_bytes: entry.width * entry.height * 4,
    },
  ];
  return {
    id: entry.id,
    width: entry.width,
    height: entry.height,
    pin_id: nextId,
    path: entry.saved_path ?? null,
  };
}

export async function saveHistoryItemAs(id: string): Promise<SaveAsResult | null> {
  if (isTauriRuntime()) {
    return await invoke<SaveAsResult | null>("save_history_item_as", { id });
  }
  const entry = mockState.history.find((item) => item.id === id);
  if (!entry || entry.original_state !== "original_available") {
    throw new Error("original image file is unavailable for Save As");
  }
  if (mockState.nextMockSaveAsResult !== undefined) {
    const res = mockState.nextMockSaveAsResult;
    mockState.nextMockSaveAsResult = undefined;
    return res;
  }
  const isMac = resolveMockPlatform() === "macos";
  return {
    path: isMac
      ? "~/Desktop/pinex_export.jpg"
      : "C:\\Users\\demo\\Desktop\\pinex_export.jpg",
    format: "jpeg",
    bytes_written: 412_880,
  };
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

export async function cancelUpdateDownload(): Promise<UpdateStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<UpdateStatusDto>("cancel_update_download");
  }
  mockState.updateDirty = true;
  mockState.updateStatus = {
    ...mockState.updateStatus,
    phase: mockState.updateStatus.latest_version ? "available" : "idle",
    downloaded_bytes: 0,
    total_bytes: null,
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

export async function getOcrModelStatus(): Promise<OcrModelStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<OcrModelStatusDto>("get_ocr_model_status");
  }
  const os = resolveMockPlatform();
  if (!mockState.ocrModelDirty) {
    mockState.ocrModelStatus = resolveInitialMockOcrModel(os);
  }
  return structuredClone(mockState.ocrModelStatus);
}

export async function downloadOcrModels(): Promise<OcrModelStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<OcrModelStatusDto>("download_ocr_models");
  }
  const os = resolveMockPlatform();
  if (os !== "windows") {
    throw new Error("Enhanced PP-OCRv5 pack is only required on Windows");
  }
  mockState.ocrModelDirty = true;
  mockState.ocrModelStatus = {
    ...mockState.ocrModelStatus,
    supported: true,
    phase: "installed",
    installed: true,
    installed_bytes: 40_740_000,
    downloaded_bytes: 40_740_000,
    total_bytes: 36_339_348,
    current_file: null,
    error: null,
  };
  return structuredClone(mockState.ocrModelStatus);
}

export async function removeOcrModels(): Promise<OcrModelStatusDto> {
  if (isTauriRuntime()) {
    return await invoke<OcrModelStatusDto>("remove_ocr_models");
  }
  const os = resolveMockPlatform();
  mockState.ocrModelDirty = true;
  mockState.ocrModelStatus = {
    ...resolveInitialMockOcrModel(os),
    phase: "not_installed",
    installed: false,
    installed_bytes: 0,
    downloaded_bytes: 0,
    total_bytes: null,
    current_file: null,
    error: null,
  };
  return structuredClone(mockState.ocrModelStatus);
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
