import type {
  HotkeyActionKey,
  HotkeyConflictError,
  HotkeyErrorKind,
  HotkeysConfig,
  LanguagePref,
  OutputFormat,
  PlatformOs,
  QueryPreviewOverrides,
  ResolvedLocale,
  ResolvedTheme,
  SettingsTabId,
  ThemePref,
} from "../types/ipc";

const BYTES_PER_KB = 1024;
const BYTES_PER_MB = 1024 * 1024;
const BYTES_PER_GB = 1024 * 1024 * 1024;

const VALID_TABS: ReadonlySet<SettingsTabId> = new Set<SettingsTabId>([
  "general",
  "hotkeys",
  "capture-pin",
  "output-palex",
  "ocr-scroll",
  "recording",
  "memory",
]);

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  if (bytes < BYTES_PER_KB) {
    return `${Math.round(bytes)} B`;
  }
  if (bytes < BYTES_PER_MB) {
    return `${(bytes / BYTES_PER_KB).toFixed(1)} KB`;
  }
  if (bytes < BYTES_PER_GB) {
    return `${(bytes / BYTES_PER_MB).toFixed(1)} MB`;
  }
  return `${(bytes / BYTES_PER_GB).toFixed(2)} GB`;
}

export function formatMegabytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0.0 MB";
  }
  return `${(bytes / BYTES_PER_MB).toFixed(1)} MB`;
}

export function bytesToMbNumber(bytes: number): number {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return 0;
  }
  return bytes / BYTES_PER_MB;
}

export function normalizeAccelerator(raw: string): string {
  const parts = raw
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean);

  if (parts.length === 0) {
    return "";
  }

  const modifiers: string[] = [];
  let keyToken = "";

  for (const part of parts) {
    const lower = part.toLowerCase();
    if (
      lower === "cmdorctrl" ||
      lower === "commandorcontrol" ||
      lower === "super" ||
      lower === "meta" ||
      lower === "cmd" ||
      lower === "command"
    ) {
      if (!modifiers.includes("CommandOrControl")) {
        modifiers.push("CommandOrControl");
      }
    } else if (lower === "ctrl" || lower === "control") {
      if (!modifiers.includes("Control")) {
        modifiers.push("Control");
      }
    } else if (lower === "alt" || lower === "option" || lower === "opt") {
      if (!modifiers.includes("Alt")) {
        modifiers.push("Alt");
      }
    } else if (lower === "shift") {
      if (!modifiers.includes("Shift")) {
        modifiers.push("Shift");
      }
    } else {
      keyToken = part.length === 1 ? part.toUpperCase() : part;
    }
  }

  const order = ["CommandOrControl", "Control", "Alt", "Shift"];
  modifiers.sort((a, b) => order.indexOf(a) - order.indexOf(b));
  return keyToken ? [...modifiers, keyToken].join("+") : modifiers.join("+");
}

export function formatHotkeyTokens(
  accelerator: string,
  platform: PlatformOs,
): string[] {
  const normalized = normalizeAccelerator(accelerator);
  if (!normalized) {
    return [];
  }

  return normalized.split("+").map((token) => {
    switch (token) {
      case "CommandOrControl":
        return platform === "macos" ? "Cmd" : "Ctrl";
      case "Control":
        return "Ctrl";
      case "Alt":
        return platform === "macos" ? "Option" : "Alt";
      case "Shift":
        return "Shift";
      default:
        return token;
    }
  });
}

export function formatHotkeyKeycaps(
  accelerator: string,
  platform: PlatformOs,
): string[] {
  const normalized = normalizeAccelerator(accelerator);
  if (!normalized) {
    return [];
  }

  if (platform !== "macos") {
    return formatHotkeyTokens(normalized, platform);
  }

  return normalized.split("+").map((token) => {
    switch (token) {
      case "CommandOrControl":
        return "\u2318";
      case "Control":
        return "\u2303";
      case "Alt":
        return "\u2325";
      case "Shift":
        return "\u21E7";
      case "Up":
        return "\u2191";
      case "Down":
        return "\u2193";
      case "Left":
        return "\u2190";
      case "Right":
        return "\u2192";
      case "Enter":
        return "\u21A9";
      default:
        return token;
    }
  });
}

export function formatMagnifierSample(format: "hex" | "rgb" | "hsl"): string {
  switch (format) {
    case "rgb":
      return "rgb(16, 185, 129)";
    case "hsl":
      return "hsl(160, 84%, 39%)";
    case "hex":
    default:
      return "#10B981";
  }
}

export function formatHotkeyDisplay(
  accelerator: string,
  platform: PlatformOs,
): string {
  const tokens = formatHotkeyTokens(accelerator, platform);
  return tokens.join(" + ");
}

const MODIFIER_ONLY_KEYS = new Set([
  "Control",
  "Shift",
  "Alt",
  "Meta",
  "OS",
  "CapsLock",
  "NumLock",
  "ScrollLock",
]);

function mapDomKeyToToken(key: string, code: string): string | null {
  if (MODIFIER_ONLY_KEYS.has(key)) {
    return null;
  }

  if (code.startsWith("Key") && code.length === 4) {
    return code.slice(3).toUpperCase();
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(key.toUpperCase())) {
    return key.toUpperCase();
  }

  switch (key) {
    case " ":
      return "Space";
    case "ArrowUp":
      return "Up";
    case "ArrowDown":
      return "Down";
    case "ArrowLeft":
      return "Left";
    case "ArrowRight":
      return "Right";
    case "PrintScreen":
      return "PrintScreen";
    case "Enter":
      return "Enter";
    case "Tab":
      return "Tab";
    default:
      if (key.length === 1 && /^[a-zA-Z0-9]$/.test(key)) {
        return key.toUpperCase();
      }
      return null;
  }
}

export interface RecordedHotkeyResult {
  action: "commit" | "cancel" | "clear" | "ignore";
  accelerator?: string;
}

export function recordHotkeyFromKeyEvent(event: {
  key: string;
  code: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}): RecordedHotkeyResult {
  if (event.key === "Escape") {
    return { action: "cancel" };
  }
  if (
    (event.key === "Backspace" || event.key === "Delete") &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    !event.shiftKey
  ) {
    return { action: "clear", accelerator: "" };
  }

  const keyToken = mapDomKeyToToken(event.key, event.code);
  if (!keyToken) {
    return { action: "ignore" };
  }

  const isFunctionKey = /^F([1-9]|1[0-2])$/.test(keyToken) || keyToken === "PrintScreen";
  const hasModifier = event.ctrlKey || event.metaKey || event.altKey || event.shiftKey;

  if (!hasModifier && !isFunctionKey) {
    return { action: "ignore" };
  }

  const parts: string[] = [];
  if (event.metaKey || event.ctrlKey) {
    parts.push("CommandOrControl");
  }
  if (event.altKey) {
    parts.push("Alt");
  }
  if (event.shiftKey) {
    parts.push("Shift");
  }
  parts.push(keyToken);

  return {
    action: "commit",
    accelerator: normalizeAccelerator(parts.join("+")),
  };
}

export function canonicalAcceleratorForPlatform(
  raw: string,
  platform: PlatformOs = "macos",
): string {
  const normalized = normalizeAccelerator(raw);
  if (!normalized || platform !== "windows") {
    return normalized;
  }
  const parts = normalized.split("+").map((token) =>
    token === "CommandOrControl" ? "Control" : token,
  );
  const modifiers: string[] = [];
  let keyToken = "";
  for (const part of parts) {
    if (part === "Control" || part === "Alt" || part === "Shift") {
      if (!modifiers.includes(part)) {
        modifiers.push(part);
      }
    } else {
      keyToken = part;
    }
  }
  const order = ["Control", "Alt", "Shift"];
  modifiers.sort((a, b) => order.indexOf(a) - order.indexOf(b));
  return keyToken ? [...modifiers, keyToken].join("+") : modifiers.join("+");
}

export function detectHotkeyConflicts(
  hotkeys: HotkeysConfig,
  platform: PlatformOs = "macos",
): Partial<Record<HotkeyActionKey, HotkeyActionKey[]>> {
  const byNormalized = new Map<string, HotkeyActionKey[]>();
  const keys = Object.keys(hotkeys) as HotkeyActionKey[];

  for (const actionKey of keys) {
    const normalized = canonicalAcceleratorForPlatform(hotkeys[actionKey], platform);
    if (!normalized) {
      continue;
    }
    const list = byNormalized.get(normalized) ?? [];
    list.push(actionKey);
    byNormalized.set(normalized, list);
  }

  const conflicts: Partial<Record<HotkeyActionKey, HotkeyActionKey[]>> = {};
  for (const actionList of byNormalized.values()) {
    if (actionList.length > 1) {
      for (const action of actionList) {
        conflicts[action] = actionList.filter((item) => item !== action);
      }
    }
  }
  return conflicts;
}

const VALID_HOTKEY_ACTIONS: ReadonlySet<string> = new Set<HotkeyActionKey>([
  "capture_region",
  "capture_last_region",
  "pin_clipboard",
  "toggle_pins_clickthrough",
  "scroll_capture",
  "record_screen",
]);

const VALID_HOTKEY_ERROR_KINDS: ReadonlySet<string> = new Set<HotkeyErrorKind>([
  "invalid",
  "duplicate",
  "occupied",
]);

export function parseHotkeyConflictError(err: unknown): HotkeyConflictError | null {
  const raw = err instanceof Error ? err.message : typeof err === "string" ? err : "";
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{")) {
    return null;
  }
  try {
    const parsed = JSON.parse(trimmed) as Partial<HotkeyConflictError>;
    if (
      parsed.code !== "hotkey_conflict" ||
      typeof parsed.kind !== "string" ||
      !VALID_HOTKEY_ERROR_KINDS.has(parsed.kind) ||
      typeof parsed.action !== "string" ||
      !VALID_HOTKEY_ACTIONS.has(parsed.action) ||
      typeof parsed.accelerator !== "string"
    ) {
      return null;
    }
    const conflictingAction =
      typeof parsed.conflicting_action === "string" &&
      VALID_HOTKEY_ACTIONS.has(parsed.conflicting_action)
        ? (parsed.conflicting_action as HotkeyActionKey)
        : null;
    return {
      code: "hotkey_conflict",
      kind: parsed.kind as HotkeyErrorKind,
      action: parsed.action as HotkeyActionKey,
      accelerator: parsed.accelerator,
      conflicting_action: conflictingAction,
      message: typeof parsed.message === "string" ? parsed.message : trimmed,
    };
  } catch {
    return null;
  }
}

export function getDefaultHotkeys(platform: PlatformOs): HotkeysConfig {
  if (platform === "macos") {
    return {
      capture_region: "Cmd+Shift+1",
      capture_last_region: "Cmd+Shift+2",
      pin_clipboard: "Cmd+Shift+P",
      toggle_pins_clickthrough: "Cmd+Shift+T",
      scroll_capture: "Cmd+Shift+L",
      record_screen: "Cmd+Shift+R",
    };
  }
  return {
    capture_region: "Ctrl+Shift+A",
    capture_last_region: "Ctrl+Shift+S",
    pin_clipboard: "Ctrl+Shift+P",
    toggle_pins_clickthrough: "Ctrl+Shift+T",
    scroll_capture: "Ctrl+Shift+L",
    record_screen: "Ctrl+Shift+R",
  };
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

export function extensionForFormat(format: OutputFormat): string {
  switch (format) {
    case "jpeg":
      return "jpg";
    case "webp":
      return "webp";
    case "png":
    default:
      return "png";
  }
}

export function renderFilenameTemplate(
  template: string,
  format: OutputFormat,
  date: Date = new Date(),
): string {
  const safeTemplate = template.trim() || "pinex_{yyyy}{MM}{dd}_{HH}{mm}{ss}";
  const year = String(date.getFullYear());
  const month = pad2(date.getMonth() + 1);
  const day = pad2(date.getDate());
  const hour = pad2(date.getHours());
  const minute = pad2(date.getMinutes());
  const second = pad2(date.getSeconds());
  const unix = String(Math.floor(date.getTime() / 1000));

  const expanded = safeTemplate
    .replaceAll("{YYYY}", year)
    .replaceAll("{yyyy}", year)
    .replaceAll("{MM}", month)
    .replaceAll("{DD}", day)
    .replaceAll("{dd}", day)
    .replaceAll("{HH}", hour)
    .replaceAll("{mm}", minute)
    .replaceAll("{ss}", second)
    .replaceAll("{unix}", unix)
    .replace(/[\\/:*?"<>|]/g, "_");

  const ext = extensionForFormat(format);
  return expanded.toLowerCase().endsWith(`.${ext}`) ? expanded : `${expanded}.${ext}`;
}

export function resolveQueryOverrides(search: string): QueryPreviewOverrides {
  const params = new URLSearchParams(search);
  const overrides: QueryPreviewOverrides = {};

  const theme = params.get("theme");
  if (theme === "light" || theme === "dark") {
    overrides.theme = theme;
  }

  const locale = params.get("locale");
  if (locale === "en" || locale === "zh-CN") {
    overrides.locale = locale;
  }

  const platform = params.get("platform");
  if (platform === "macos" || platform === "windows") {
    overrides.platform = platform;
  }

  const tab = params.get("tab") as SettingsTabId | null;
  if (tab && VALID_TABS.has(tab)) {
    overrides.tab = tab;
  }

  const view = params.get("view");
  if (view === "tray" || view === "settings") {
    overrides.view = view;
  }

  const guide = params.get("guide");
  if (guide === "permissions") {
    overrides.guide = "permissions";
  }

  const update = params.get("update");
  if (update === "available" || update === "downloading" || update === "up_to_date") {
    overrides.update = update;
  }

  const ocrModel = params.get("ocrModel");
  if (
    ocrModel === "not_installed" ||
    ocrModel === "downloading" ||
    ocrModel === "installed" ||
    ocrModel === "error"
  ) {
    overrides.ocrModel = ocrModel;
  }

  const portable = params.get("portable");
  if (portable === "1" || portable === "true") {
    overrides.portable = true;
  }

  return overrides;
}

export function resolveEffectiveTheme(
  themePref: ThemePref,
  systemPrefersDark: boolean,
  override?: ResolvedTheme,
): ResolvedTheme {
  if (override) {
    return override;
  }
  if (themePref === "light" || themePref === "dark") {
    return themePref;
  }
  return systemPrefersDark ? "dark" : "light";
}

export function resolveEffectiveLocale(
  languagePref: LanguagePref,
  navigatorLanguage: string,
  override?: ResolvedLocale,
): ResolvedLocale {
  if (override) {
    return override;
  }
  if (languagePref === "en" || languagePref === "zh-CN") {
    return languagePref;
  }
  return navigatorLanguage.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

export function formatDurationSeconds(seconds: number): string {
  const clamped = Math.max(0, Math.round(seconds));
  const mins = Math.floor(clamped / 60);
  const secs = clamped % 60;
  if (mins === 0) {
    return `${secs}s`;
  }
  if (secs === 0) {
    return `${mins}m`;
  }
  return `${mins}m ${secs}s`;
}

export function formatTimestampShort(ms: number, locale: ResolvedLocale): string {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) {
    return "--";
  }
  try {
    return new Intl.DateTimeFormat(locale === "zh-CN" ? "zh-CN" : "en-US", {
      month: "short",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(date);
  } catch {
    return date.toISOString().slice(0, 16).replace("T", " ");
  }
}
