export type LanguagePref = "auto" | "en" | "zh-CN";
export type ResolvedLocale = "en" | "zh-CN";
export type ThemePref = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type PlatformOs = "macos" | "windows";
export type MagnifierFormat = "hex" | "rgb" | "hsl";
export type PinScrollAction = "zoom" | "opacity";
export type PinDoubleClickAction = "close" | "collapse";
export type OutputFormat = "png" | "jpeg" | "webp";
export type OcrEnginePref = "auto" | "native" | "ppocr_v5";
export type ScrollMode = "auto" | "manual";
export type RecordFormat = "mp4" | "gif";
export type RecordFps = 15 | 30 | 60;

export type SettingsTabId =
  | "general"
  | "hotkeys"
  | "capture-pin"
  | "output-palex"
  | "ocr-scroll"
  | "recording"
  | "memory";

export interface HotkeysConfig {
  capture_region: string;
  capture_last_region: string;
  pin_clipboard: string;
  toggle_pins_clickthrough: string;
  scroll_capture: string;
  record_screen: string;
}

export type HotkeyActionKey = keyof HotkeysConfig;

export type HotkeyErrorKind = "invalid" | "duplicate" | "occupied";

export interface HotkeyConflictError {
  code: "hotkey_conflict";
  kind: HotkeyErrorKind;
  action: HotkeyActionKey;
  accelerator: string;
  conflicting_action?: HotkeyActionKey | null;
  message: string;
}

export interface CaptureConfig {
  window_snap: boolean;
  element_snap: boolean;
  magnifier_format: MagnifierFormat;
  copy_on_finish: boolean;
}

export interface PinConfig {
  default_opacity: number;
  scroll_action: PinScrollAction;
  double_click_action: PinDoubleClickAction;
  compress_idle_after_secs: number;
  show_shadow: boolean;
}

export interface OutputConfig {
  save_dir: string | null;
  filename_template: string;
  format: OutputFormat;
  jpeg_quality: number;
  palex_compatible_clipboard: boolean;
}

export interface HistoryConfig {
  enabled: boolean;
  max_items: number;
  max_disk_mb: number;
}

export interface OcrConfig {
  preferred_languages: string[];
  worker_idle_ttl_secs: number;
  detect_qr: boolean;
  engine: OcrEnginePref;
}

export type OcrModelPhase = "not_installed" | "downloading" | "installed" | "error";

export interface OcrModelStatusDto {
  supported: boolean;
  phase: OcrModelPhase;
  installed: boolean;
  installed_bytes: number;
  downloaded_bytes: number;
  total_bytes: number | null;
  current_file: string | null;
  error: string | null;
  model_dir: string;
}

export interface ScrollConfig {
  mode: ScrollMode;
}

export interface RecordConfig {
  format: RecordFormat;
  fps: number;
  max_duration_secs: number;
}

export interface AppConfig {
  language: LanguagePref;
  theme: ThemePref;
  launch_at_login: boolean;
  auto_check_updates: boolean;
  hotkeys: HotkeysConfig;
  capture: CaptureConfig;
  pin: PinConfig;
  output: OutputConfig;
  history: HistoryConfig;
  ocr: OcrConfig;
  scroll: ScrollConfig;
  record: RecordConfig;
}

export interface MemorySnapshot {
  rss_bytes: number;
  virtual_bytes: number;
  active_pins: number;
  pin_pixel_bytes: number;
  live_buffer_bytes: number;
  ocr_worker_running: boolean;
  record_worker_running: boolean;
  settings_webview_open: boolean;
}

export interface PinSummary {
  id: number | string;
  width: number;
  height: number;
  x?: number;
  y?: number;
  scale: number;
  opacity: number;
  rotation?: number;
  flip_h?: boolean;
  flip_v?: boolean;
  click_through: boolean;
  collapsed: boolean;
  compressed: boolean;
  memory_bytes: number;
}

export type HistoryOriginalState =
  | "original_available"
  | "thumbnail_only"
  | "original_missing";

export interface HistoryItem {
  id: string;
  created_at_ms: number;
  width: number;
  height: number;
  format: string;
  file_size_bytes: number;
  thumbnail_path: string;
  saved_path?: string | null;
  label?: string | null;
  original_state: HistoryOriginalState;
  original_format?: string | null;
  original_file_size_bytes?: number | null;
  thumbnail_available: boolean;
}

export interface HistoryPreviewDto {
  entry: HistoryItem;
  data_url: string | null;
  preview_width: number;
  preview_height: number;
}

export interface HistoryActionResult {
  id: string;
  width: number;
  height: number;
  pin_id?: number | null;
  path?: string | null;
}

export interface SaveAsResult {
  path: string;
  format: OutputFormat;
  bytes_written: number;
}

export interface PlatformInfo {
  os: PlatformOs;
  arch: string;
  app_version: string;
  portable_mode: boolean;
  data_dir: string;
}

export interface PermissionStatus {
  screen_recording: boolean;
  accessibility: boolean;
}

export type PermissionKind = "screen_recording" | "accessibility";

export type UpdatePhase =
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "installing"
  | "error";

export interface UpdateStatusDto {
  phase: UpdatePhase;
  current_version: string;
  latest_version: string | null;
  release_notes: string | null;
  published_at: string | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  error: string | null;
  checked_at_ms: number | null;
  can_install_in_app: boolean;
  no_release_yet?: boolean;
  install_block_reason?: string | null;
}

export interface TrayStatusDto {
  memory: MemorySnapshot;
  permissions: PermissionStatus;
  recording: boolean;
  all_pins_click_through: boolean;
  platform: PlatformInfo;
  available_update_version?: string | null;
}

export interface QueryPreviewOverrides {
  theme?: ResolvedTheme;
  locale?: ResolvedLocale;
  platform?: PlatformOs;
  tab?: SettingsTabId;
  view?: "settings" | "tray";
  guide?: "permissions";
  update?: "available" | "downloading" | "up_to_date";
  ocrModel?: OcrModelPhase;
  portable?: boolean;
}
