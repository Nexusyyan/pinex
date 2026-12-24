//! Isolated ephemeral Settings WebView subprocess (`--worker settings`) and parent RPC supervisor.
//!
//! Running the Tauri Settings WebView in an ephemeral child process of the same executable keeps
//! WebKit/WebView2, CoreUI, Metal, and libmalloc framework state completely out of the long-lived
//! tray daemon. When the user closes the Settings window, the child process exits immediately and
//! the OS kernel reclaims 100% of WebView memory, keeping the tray daemon at ~13 MB forever.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use pinex_capture::PermissionKind;
use pinex_core::config::{LanguageSetting, ThemeSetting};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(target_os = "macos")]
use tauri::TitleBarStyle;
use tauri::{
    AppHandle, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};

use crate::autostart::is_autostart_isolated;
use crate::commands::{self, SETTINGS_WINDOW_LABEL};
use crate::native_bridge;
use crate::ocr_models::OcrModelStatusDto;
use crate::save_dialog::SaveAsResult;
use crate::state::{
    HistoryActionResult, HostAppConfig, HostState, PlatformInfoDto, TrayStatusDto,
};
use crate::tray::{self, TRAY_POPUP_HEIGHT, TRAY_POPUP_LABEL, TRAY_POPUP_WIDTH};
use crate::updater::{self, UpdateStatusDto};

const RPC_PREFIX: &str = "PINEX_RPC ";
#[cfg(target_os = "macos")]
const WORKER_QUIT_MENU_ID: &str = "pinex-worker-quit";

#[cfg(target_os = "macos")]
fn build_worker_macos_menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};

    // Route Cmd+Q to our custom menu item instead of PredefinedMenuItem::quit so quitting from
    // an ephemeral worker notifies the parent tray daemon via PINEX_RPC and exits the whole app.
    let quit_item = MenuItem::with_id(
        app,
        WORKER_QUIT_MENU_ID,
        "Quit Pinex",
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let app_menu = Submenu::with_items(
        app,
        "Pinex",
        true,
        &[
            &PredefinedMenuItem::about(app, None, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;
    let file_menu = Submenu::with_items(
        app,
        "File",
        true,
        &[&PredefinedMenuItem::close_window(app, None)?],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&app_menu, &file_menu, &edit_menu])
}

#[cfg(target_os = "macos")]
fn dispatch_worker_quit(app: &AppHandle, rpc: &Arc<ChildRpcClient>) {
    let handle = app.clone();
    let client = Arc::clone(rpc);
    let _ = thread::Builder::new()
        .name("pinex-worker-quit".to_string())
        .spawn(move || {
            let _ = client.call::<Value>("quit_app", Value::Null);
            handle.exit(0);
        });
}

/// Request sent from the ephemeral `--worker settings` child to the main tray daemon over stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Message sent from the main tray daemon to the ephemeral `--worker settings` child over stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParentToChild {
    Response {
        id: u64,
        ok: bool,
        #[serde(default)]
        result: Value,
        #[serde(default)]
        error: Option<String>,
    },
    Focus {
        #[serde(default)]
        section: Option<String>,
        #[serde(default)]
        guide: Option<String>,
    },
    Close,
}

/// CLI options parsed for `--worker settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsWorkerArgs {
    pub section: Option<String>,
    pub guide: Option<String>,
    pub audit_close_after_secs: Option<u64>,
}

/// CLI options parsed for `--worker tray`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayWorkerArgs {
    pub x: i32,
    pub y: i32,
    pub height: u32,
    pub audit_close_after_secs: Option<u64>,
}

impl Default for TrayWorkerArgs {
    fn default() -> Self {
        Self {
            x: 120,
            y: 48,
            height: TRAY_POPUP_HEIGHT as u32,
            audit_close_after_secs: None,
        }
    }
}

/// Parses `--section`, `--guide`, and `--audit-close-secs` flags forwarded to `--worker settings`.
#[must_use]
pub fn parse_settings_worker_args(args: &[String]) -> SettingsWorkerArgs {
    let mut section = None;
    let mut guide = None;
    let mut audit_close_after_secs = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--section" {
            if let Some(val) = args.get(i + 1) {
                section = Some(val.clone());
                i += 1;
            }
        } else if let Some(val) = arg.strip_prefix("--section=") {
            section = Some(val.to_string());
        } else if arg == "--guide" {
            if let Some(val) = args.get(i + 1) {
                guide = Some(val.clone());
                i += 1;
            }
        } else if let Some(val) = arg.strip_prefix("--guide=") {
            guide = Some(val.to_string());
        } else if arg == "--audit-close-secs" {
            if let Some(raw) = args.get(i + 1)
                && let Ok(secs) = raw.parse::<u64>()
            {
                audit_close_after_secs = Some(secs.clamp(1, 60));
                i += 1;
            }
        } else if let Some(raw) = arg.strip_prefix("--audit-close-secs=")
            && let Ok(secs) = raw.parse::<u64>()
        {
            audit_close_after_secs = Some(secs.clamp(1, 60));
        }
        i += 1;
    }
    SettingsWorkerArgs {
        section,
        guide,
        audit_close_after_secs,
    }
}

/// Parses `--x`, `--y`, `--height`, and `--audit-close-secs` flags forwarded to `--worker tray`.
#[must_use]
pub fn parse_tray_worker_args(args: &[String]) -> TrayWorkerArgs {
    let mut x = 120_i32;
    let mut y = 48_i32;
    let mut height = TRAY_POPUP_HEIGHT as u32;
    let mut audit_close_after_secs = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--x" {
            if let Some(raw) = args.get(i + 1)
                && let Ok(v) = raw.parse::<i32>()
            {
                x = v;
                i += 1;
            }
        } else if let Some(raw) = arg.strip_prefix("--x=")
            && let Ok(v) = raw.parse::<i32>()
        {
            x = v;
        } else if arg == "--y" {
            if let Some(raw) = args.get(i + 1)
                && let Ok(v) = raw.parse::<i32>()
            {
                y = v;
                i += 1;
            }
        } else if let Some(raw) = arg.strip_prefix("--y=")
            && let Ok(v) = raw.parse::<i32>()
        {
            y = v;
        } else if arg == "--height" {
            if let Some(raw) = args.get(i + 1)
                && let Ok(v) = raw.parse::<u32>()
            {
                height = v.clamp(360, 620);
                i += 1;
            }
        } else if let Some(raw) = arg.strip_prefix("--height=")
            && let Ok(v) = raw.parse::<u32>()
        {
            height = v.clamp(360, 620);
        } else if arg == "--audit-close-secs" {
            if let Some(raw) = args.get(i + 1)
                && let Ok(secs) = raw.parse::<u64>()
            {
                audit_close_after_secs = Some(secs.clamp(1, 60));
                i += 1;
            }
        } else if let Some(raw) = arg.strip_prefix("--audit-close-secs=")
            && let Ok(secs) = raw.parse::<u64>()
        {
            audit_close_after_secs = Some(secs.clamp(1, 60));
        }
        i += 1;
    }
    TrayWorkerArgs {
        x,
        y,
        height,
        audit_close_after_secs,
    }
}

fn write_rpc_line<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), String> {
    let encoded = serde_json::to_string(msg).map_err(|err| format!("rpc encode error: {err}"))?;
    writer
        .write_all(RPC_PREFIX.as_bytes())
        .map_err(|err| format!("rpc write error: {err}"))?;
    writer
        .write_all(encoded.as_bytes())
        .map_err(|err| format!("rpc write error: {err}"))?;
    writer
        .write_all(b"\n")
        .map_err(|err| format!("rpc write error: {err}"))?;
    writer
        .flush()
        .map_err(|err| format!("rpc flush error: {err}"))
}

fn decode_rpc_line<T: for<'de> Deserialize<'de>>(line: &str) -> Option<T> {
    let payload = line.trim_end_matches(['\r', '\n']).strip_prefix(RPC_PREFIX)?;
    serde_json::from_str(payload).ok()
}

struct ActiveSettingsChild {
    id: u64,
    child: Arc<Mutex<Child>>,
    stdin: Arc<Mutex<BufWriter<ChildStdin>>>,
}

impl ActiveSettingsChild {
    fn is_alive(&self) -> bool {
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    fn send(&self, msg: &ParentToChild) -> Result<(), String> {
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "settings child stdin lock poisoned".to_string())?;
        write_rpc_line(&mut *stdin, msg)
    }

    fn terminate(self) {
        let _ = self.send(&ParentToChild::Close);
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_millis(600);
        if let Ok(mut child) = self.child.lock() {
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    _ => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Parent-side supervisor managing the single ephemeral `--worker settings` child process.
#[derive(Default)]
pub struct SettingsSupervisor {
    next_id: AtomicU64,
    active: Arc<Mutex<Option<ActiveSettingsChild>>>,
}

impl SettingsSupervisor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            active: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns `true` while the ephemeral Settings worker child process is alive.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let Ok(mut guard) = self.active.lock() else {
            return false;
        };
        if let Some(child) = guard.as_ref() {
            if child.is_alive() {
                return true;
            }
            *guard = None;
        }
        false
    }

    /// Spawns `--worker settings` lazily, or focuses the already-open Settings child window.
    pub fn open_or_focus(
        &self,
        app: &AppHandle,
        section: Option<&str>,
        guide: Option<&str>,
        audit_close_after_secs: Option<u64>,
    ) -> Result<(), String> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "settings supervisor lock poisoned".to_string())?;

        if let Some(existing) = guard.as_ref() {
            if existing.is_alive()
                && existing
                    .send(&ParentToChild::Focus {
                        section: section.map(ToString::to_string),
                        guide: guide.map(ToString::to_string),
                    })
                    .is_ok()
            {
                return Ok(());
            }
            if let Some(dead) = guard.take() {
                dead.terminate();
            }
        }

        let exe = std::env::current_exe()
            .map_err(|err| format!("failed to resolve current executable: {err}"))?;
        let mut args: Vec<OsString> = vec![OsString::from("--worker"), OsString::from("settings")];
        if let Some(sec) = commands::sanitize_settings_section(section) {
            args.push(OsString::from("--section"));
            args.push(OsString::from(sec));
        }
        if let Some(g) = commands::sanitize_settings_guide(guide) {
            args.push(OsString::from("--guide"));
            args.push(OsString::from(g));
        }
        if let Some(close_secs) = audit_close_after_secs
            && is_autostart_isolated()
        {
            args.push(OsString::from("--audit-close-secs"));
            args.push(OsString::from(close_secs.to_string()));
        }

        let mut cmd = Command::new(exe);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn ephemeral settings worker: {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to attach settings worker stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "failed to attach settings worker stdout".to_string())?;

        let instance_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let child_arc = Arc::new(Mutex::new(child));
        let stdin_arc = Arc::new(Mutex::new(BufWriter::new(stdin)));

        *guard = Some(ActiveSettingsChild {
            id: instance_id,
            child: Arc::clone(&child_arc),
            stdin: Arc::clone(&stdin_arc),
        });
        drop(guard);

        if let Some(state) = app.try_state::<Arc<HostState>>() {
            state.memory_tracker.set_settings_webview_open(true);
        }
        tray::refresh_tray_status(app);

        let active_slot = Arc::clone(&self.active);
        let app_handle = app.clone();
        let _ = thread::Builder::new()
            .name("pinex-settings-rpc".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let Some(req) = decode_rpc_line::<RpcRequest>(&line) else {
                                continue;
                            };
                            if !dispatch_parent_rpc(&app_handle, &stdin_arc, req) {
                                break;
                            }
                        }
                    }
                }

                if let Ok(mut child_guard) = child_arc.lock() {
                    let _ = child_guard.wait();
                }
                if let Ok(mut slot) = active_slot.lock()
                    && slot.as_ref().is_some_and(|c| c.id == instance_id)
                {
                    *slot = None;
                }
                if let Some(state) = app_handle.try_state::<Arc<HostState>>() {
                    state.memory_tracker.set_settings_webview_open(false);
                }
                tray::refresh_tray_status(&app_handle);
            });

        Ok(())
    }

    /// Gracefully closes and reaps any running ephemeral Settings worker process.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.active.lock()
            && let Some(active) = guard.take()
        {
            active.terminate();
        }
    }
}

impl Drop for SettingsSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Parent-side supervisor managing the single ephemeral `--worker tray` popover child process.
///
/// Tracks `last_closed_at` with a 280 ms debounce so clicking the macOS menu bar icon while the
/// popover is open cleanly closes it instead of blur-closing and immediately reopening.
#[derive(Default)]
pub struct TraySupervisor {
    next_id: AtomicU64,
    active: Arc<Mutex<Option<ActiveSettingsChild>>>,
    last_closed_at: Arc<Mutex<Option<Instant>>>,
}

impl TraySupervisor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            active: Arc::new(Mutex::new(None)),
            last_closed_at: Arc::new(Mutex::new(None)),
        }
    }

    /// Toggles the custom tray popover: closes if currently open (or just closed by blur),
    /// otherwise spawns a fresh `--worker tray` anchored at `(x, y)` with logical `height`.
    pub fn toggle(
        &self,
        app: &AppHandle,
        x: i32,
        y: i32,
        height: u32,
        audit_close_after_secs: Option<u64>,
    ) -> Result<(), String> {
        {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| "tray supervisor lock poisoned".to_string())?;
            if let Some(existing) = guard.take() {
                let was_alive = existing.is_alive();
                existing.terminate();
                if let Ok(mut ts) = self.last_closed_at.lock() {
                    *ts = Some(Instant::now());
                }
                if was_alive {
                    return Ok(());
                }
            }
        }

        if let Ok(ts) = self.last_closed_at.lock()
            && let Some(closed_at) = *ts
            && closed_at.elapsed() < Duration::from_millis(280)
        {
            return Ok(());
        }

        self.open(app, x, y, height, audit_close_after_secs)
    }

    /// Opens (or replaces) the ephemeral `--worker tray` popover at `(x, y)` with logical `height`.
    pub fn open(
        &self,
        app: &AppHandle,
        x: i32,
        y: i32,
        height: u32,
        audit_close_after_secs: Option<u64>,
    ) -> Result<(), String> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "tray supervisor lock poisoned".to_string())?;
        if let Some(existing) = guard.take() {
            existing.terminate();
        }

        let exe = std::env::current_exe()
            .map_err(|err| format!("failed to resolve current executable: {err}"))?;
        let mut args: Vec<OsString> = vec![
            OsString::from("--worker"),
            OsString::from("tray"),
            OsString::from("--x"),
            OsString::from(x.to_string()),
            OsString::from("--y"),
            OsString::from(y.to_string()),
            OsString::from("--height"),
            OsString::from(height.to_string()),
        ];
        if let Some(close_secs) = audit_close_after_secs
            && is_autostart_isolated()
        {
            args.push(OsString::from("--audit-close-secs"));
            args.push(OsString::from(close_secs.to_string()));
        }

        let mut cmd = Command::new(exe);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn ephemeral tray worker: {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to attach tray worker stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "failed to attach tray worker stdout".to_string())?;

        let instance_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let child_arc = Arc::new(Mutex::new(child));
        let stdin_arc = Arc::new(Mutex::new(BufWriter::new(stdin)));

        *guard = Some(ActiveSettingsChild {
            id: instance_id,
            child: Arc::clone(&child_arc),
            stdin: Arc::clone(&stdin_arc),
        });
        drop(guard);

        let active_slot = Arc::clone(&self.active);
        let closed_slot = Arc::clone(&self.last_closed_at);
        let app_handle = app.clone();
        let _ = thread::Builder::new()
            .name("pinex-tray-rpc".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let Some(req) = decode_rpc_line::<RpcRequest>(&line) else {
                                continue;
                            };
                            if !dispatch_parent_rpc(&app_handle, &stdin_arc, req) {
                                break;
                            }
                        }
                    }
                }

                if let Ok(mut child_guard) = child_arc.lock() {
                    let _ = child_guard.wait();
                }
                if let Ok(mut slot) = active_slot.lock()
                    && slot.as_ref().is_some_and(|c| c.id == instance_id)
                {
                    *slot = None;
                }
                if let Ok(mut ts) = closed_slot.lock() {
                    *ts = Some(Instant::now());
                }
                tray::refresh_tray_status(&app_handle);
            });

        Ok(())
    }

    /// Gracefully closes and reaps any running ephemeral tray popover worker process.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.active.lock()
            && let Some(active) = guard.take()
        {
            active.terminate();
            if let Ok(mut ts) = self.last_closed_at.lock() {
                *ts = Some(Instant::now());
            }
        }
    }
}

impl Drop for TraySupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn is_interactive_dialog_rpc(method: &str) -> bool {
    matches!(
        method,
        "save_history_item_as" | "save_pin_as" | "save_clipboard_as"
    )
}

fn dispatch_parent_rpc(
    app: &AppHandle,
    stdin_arc: &Arc<Mutex<BufWriter<ChildStdin>>>,
    req: RpcRequest,
) -> bool {
    if is_interactive_dialog_rpc(&req.method) {
        let app_clone = app.clone();
        let out_clone = Arc::clone(stdin_arc);
        let _ = thread::Builder::new()
            .name("pinex-rpc-dialog".to_string())
            .spawn(move || {
                let response = handle_parent_rpc(&app_clone, req);
                if let Ok(mut out) = out_clone.lock() {
                    let _ = write_rpc_line(&mut *out, &response);
                }
            });
        return true;
    }
    let response = handle_parent_rpc(app, req);
    if let Ok(mut out) = stdin_arc.lock() {
        return write_rpc_line(&mut *out, &response).is_ok();
    }
    false
}

fn handle_parent_rpc(app: &AppHandle, req: RpcRequest) -> ParentToChild {
    let Some(state_ref) = app.try_state::<Arc<HostState>>() else {
        return ParentToChild::Response {
            id: req.id,
            ok: false,
            result: Value::Null,
            error: Some("host state unavailable".to_string()),
        };
    };
    let state = Arc::clone(state_ref.inner());

    let outcome: Result<Value, String> = match req.method.as_str() {
        "get_config" => state
            .get_config()
            .and_then(|cfg| serde_json::to_value(cfg).map_err(|e| e.to_string())),
        "save_config" => serde_json::from_value::<HostAppConfig>(req.params)
            .map_err(|e| format!("invalid config payload: {e}"))
            .and_then(|cfg| {
                let saved = commands::apply_and_save_config(app, &state, cfg)?;
                serde_json::to_value(saved).map_err(|e| e.to_string())
            }),
        "get_memory_stats" => {
            serde_json::to_value(state.memory_snapshot()).map_err(|e| e.to_string())
        }
        "list_active_pins" => state
            .list_active_pins()
            .and_then(|pins| serde_json::to_value(pins).map_err(|e| e.to_string())),
        "close_all_pins" => {
            let closed = state
                .pin_manager
                .lock()
                .map_err(|_| "pin manager lock poisoned".to_string())
                .map(|mut pins| pins.close_all());
            closed.map(|count| {
                native_bridge::close_all_pin_windows(app);
                let _ = state.memory_snapshot();
                tray::refresh_tray_status(app);
                json!(count)
            })
        }
        "release_idle_pin_caches" => state.release_idle_pin_caches().and_then(|snap| {
            tray::refresh_tray_status(app);
            serde_json::to_value(snap).map_err(|e| e.to_string())
        }),
        "get_history_items" => state
            .get_history_items()
            .and_then(|items| serde_json::to_value(items).map_err(|e| e.to_string())),
        "get_history_preview" => req
            .params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing history item id".to_string())
            .and_then(|id| state.get_history_preview(id))
            .and_then(|preview| serde_json::to_value(preview).map_err(|e| e.to_string())),
        "reveal_history_item" => req
            .params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing history item id".to_string())
            .and_then(|id| commands::reveal_history_item_action(&state, id))
            .map(|()| Value::Null),
        "copy_history_original" => req
            .params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing history item id".to_string())
            .and_then(|id| state.copy_history_original(id))
            .and_then(|res| serde_json::to_value(res).map_err(|e| e.to_string())),
        "pin_history_original" => req
            .params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing history item id".to_string())
            .and_then(|id| commands::pin_history_original_action(app, &state, id))
            .and_then(|res| serde_json::to_value(res).map_err(|e| e.to_string())),
        "save_history_item_as" => req
            .params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing history item id".to_string())
            .and_then(|id| {
                let res = commands::save_history_item_as_action(&state, id)?;
                tray::refresh_tray_status(app);
                serde_json::to_value(res).map_err(|e| e.to_string())
            }),
        "save_pin_as" => req
            .params
            .get("pin_id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "missing pin_id".to_string())
            .and_then(|pin_id| {
                let res = commands::save_pin_as_action(&state, pin_id)?;
                tray::refresh_tray_status(app);
                serde_json::to_value(res).map_err(|e| e.to_string())
            }),
        "save_clipboard_as" => commands::save_clipboard_as_action(&state).and_then(|res| {
            tray::refresh_tray_status(app);
            serde_json::to_value(res).map_err(|e| e.to_string())
        }),
        "clear_history" => state.clear_history().map(|()| Value::Null),
        "get_platform_info" => {
            serde_json::to_value(state.platform_info()).map_err(|e| e.to_string())
        }
        "check_permissions" => {
            serde_json::to_value(state.check_permissions()).map_err(|e| e.to_string())
        }
        "request_permission" => serde_json::from_value::<PermissionKind>(req.params)
            .map_err(|e| format!("invalid permission kind: {e}"))
            .and_then(|kind| commands::request_permission_action(app, kind))
            .and_then(|status| serde_json::to_value(status).map_err(|e| e.to_string())),
        "open_permission_settings" => serde_json::from_value::<PermissionKind>(req.params)
            .map_err(|e| format!("invalid permission kind: {e}"))
            .and_then(commands::open_permission_settings_action)
            .map(|()| Value::Null),
        "reveal_app_in_finder" => commands::reveal_app_in_finder_action().map(|()| Value::Null),
        "relaunch_app" => commands::relaunch_application(app).map(|()| Value::Null),
        "get_tray_status" => serde_json::to_value(state.tray_status()).map_err(|e| e.to_string()),
        "get_update_status" => {
            serde_json::to_value(state.updater.snapshot()).map_err(|e| e.to_string())
        }
        "check_for_updates" => {
            let dto = updater::start_check_for_updates(app, &state, false);
            serde_json::to_value(dto).map_err(|e| e.to_string())
        }
        "install_update" => updater::start_install_update(app, &state)
            .and_then(|dto| serde_json::to_value(dto).map_err(|e| e.to_string())),
        "cancel_update_download" => {
            let dto = updater::cancel_update_download(&state);
            serde_json::to_value(dto).map_err(|e| e.to_string())
        }
        "open_releases_page" => updater::open_releases_page().map(|()| Value::Null),
        "get_ocr_model_status" => {
            serde_json::to_value(state.ocr_models.snapshot()).map_err(|e| e.to_string())
        }
        "download_ocr_models" => state
            .ocr_models
            .start_download_background()
            .and_then(|dto| serde_json::to_value(dto).map_err(|e| e.to_string())),
        "remove_ocr_models" => {
            state.shutdown_ocr_worker();
            state
                .ocr_models
                .remove_models()
                .and_then(|dto| serde_json::to_value(dto).map_err(|e| e.to_string()))
        }
        "trigger_capture" => {
            tray::hide_tray_popup(app);
            commands::start_capture_overlay(app).map(|()| Value::Null)
        }
        "trigger_pin_clipboard" => {
            tray::hide_tray_popup(app);
            commands::pin_from_clipboard(app).map(|()| Value::Null)
        }
        "trigger_scroll_capture" => {
            tray::hide_tray_popup(app);
            commands::start_scroll_capture_background(app, None);
            Ok(Value::Null)
        }
        "toggle_recording" => {
            tray::hide_tray_popup(app);
            commands::toggle_recording_action(app, None);
            Ok(Value::Null)
        }
        "toggle_all_pins_clickthrough" => {
            commands::toggle_all_pins_clickthrough_action(app);
            Ok(json!(state.are_all_pins_click_through()))
        }
        "open_settings_section" => {
            let section = req
                .params
                .get("section")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let guide = req
                .params
                .get("guide")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            tray::hide_tray_popup(app);
            commands::open_or_focus_settings_with_guide(
                app,
                section.as_deref(),
                guide.as_deref(),
                None,
            )
            .map(|()| Value::Null)
        }
        "quit_app" => {
            let handle = app.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(60));
                commands::quit_application(&handle);
            });
            Ok(Value::Null)
        }
        other => Err(format!("unknown host RPC method '{other}'")),
    };

    match outcome {
        Ok(result) => ParentToChild::Response {
            id: req.id,
            ok: true,
            result,
            error: None,
        },
        Err(err) => ParentToChild::Response {
            id: req.id,
            ok: false,
            result: Value::Null,
            error: Some(err),
        },
    }
}

/// Child-side synchronous RPC client communicating with the parent tray daemon via stdio.
struct ChildRpcClient {
    next_id: AtomicU64,
    stdout: Mutex<BufWriter<std::io::Stdout>>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
}

impl ChildRpcClient {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            stdout: Mutex::new(BufWriter::new(std::io::stdout())),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn call<R: for<'de> Deserialize<'de>>(&self, method: &str, params: Value) -> Result<R, String> {
        self.call_with_timeout(method, params, Duration::from_secs(10))
    }

    fn call_with_timeout<R: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<R, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| "rpc pending map poisoned".to_string())?;
            pending.insert(id, tx);
        }

        let req = RpcRequest {
            id,
            method: method.to_string(),
            params,
        };
        let send_res = {
            let mut out = self
                .stdout
                .lock()
                .map_err(|_| "rpc stdout lock poisoned".to_string())?;
            write_rpc_line(&mut *out, &req)
        };
        if let Err(err) = send_res {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(err);
        }

        let value = rx
            .recv_timeout(timeout)
            .map_err(|_| format!("timed out waiting for parent RPC '{method}'"))??;

        serde_json::from_value(value)
            .map_err(|err| format!("failed to decode RPC response for '{method}': {err}"))
    }

    fn complete(&self, id: u64, res: Result<Value, String>) {
        if let Ok(mut pending) = self.pending.lock()
            && let Some(tx) = pending.remove(&id)
        {
            let _ = tx.send(res);
        }
    }
}

#[tauri::command]
async fn worker_get_config(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<HostAppConfig, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_config", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_save_config(
    rpc: State<'_, Arc<ChildRpcClient>>,
    config: HostAppConfig,
) -> Result<HostAppConfig, String> {
    let client = Arc::clone(rpc.inner());
    let params = serde_json::to_value(config).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || client.call("save_config", params))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_get_memory_stats(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_core::memory::MemorySnapshot, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_memory_stats", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_list_active_pins(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<Vec<pinex_native_ui::PinSummary>, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("list_active_pins", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_close_all_pins(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<usize, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("close_all_pins", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_release_idle_pin_caches(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_core::memory::MemorySnapshot, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call("release_idle_pin_caches", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_get_history_items(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<Vec<pinex_core::history::HistoryEntry>, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_history_items", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_clear_history(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value =
        tauri::async_runtime::spawn_blocking(move || client.call("clear_history", Value::Null))
            .await
            .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn worker_get_platform_info(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<PlatformInfoDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_platform_info", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_check_permissions(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_capture::PermissionStatus, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("check_permissions", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn worker_trigger_capture(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value =
        tauri::async_runtime::spawn_blocking(move || client.call("trigger_capture", Value::Null))
            .await
            .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn worker_trigger_pin_clipboard(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("trigger_pin_clipboard", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn worker_close_settings_window(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(SETTINGS_WINDOW_LABEL) {
        window
            .close()
            .map_err(|err| format!("failed to close settings window: {err}"))?;
    } else {
        app.exit(0);
    }
    Ok(())
}

/// Runs the ephemeral Settings WebView child process (`--worker settings`).
///
/// Exits immediately with code 0 when the Settings window is destroyed or the parent stdin closes.
pub fn run_settings_worker(args: SettingsWorkerArgs) -> i32 {
    let rpc = Arc::new(ChildRpcClient::new());
    let rpc_for_setup = Arc::clone(&rpc);
    #[cfg(target_os = "macos")]
    let rpc_for_menu = Arc::clone(&rpc);

    let app = tauri::Builder::default()
        .enable_macos_default_menu(false)
        .manage(Arc::clone(&rpc))
        .on_menu_event(move |app, event| {
            #[cfg(target_os = "macos")]
            if event.id().as_ref() == WORKER_QUIT_MENU_ID {
                dispatch_worker_quit(app, &rpc_for_menu);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (app, event);
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                if let Ok(menu) = build_worker_macos_menu(app.handle()) {
                    let _ = app.set_menu(menu);
                }
            }

            if let Ok(res) = pinex_core::config::resolve_data_dir_info() {
                let _ = app
                    .asset_protocol_scope()
                    .allow_directory(&res.path, true);
            }

            // Start stdin listener before making the initial RPC call so parent replies resolve immediately.
            let rx_rpc = Arc::clone(&rpc_for_setup);
            let rx_app = app.handle().clone();
            let _ = thread::Builder::new()
                .name("pinex-settings-parent-rx".to_string())
                .spawn(move || {
                    let stdin = std::io::stdin();
                    let mut reader = BufReader::new(stdin.lock());
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => {
                                rx_app.exit(0);
                                break;
                            }
                            Ok(_) => {
                                let Some(msg) = decode_rpc_line::<ParentToChild>(&line) else {
                                    continue;
                                };
                                match msg {
                                    ParentToChild::Response {
                                        id,
                                        ok,
                                        result,
                                        error,
                                    } => {
                                        let outcome = if ok {
                                            Ok(result)
                                        } else {
                                            Err(error.unwrap_or_else(|| {
                                                "parent RPC call failed".to_string()
                                            }))
                                        };
                                        rx_rpc.complete(id, outcome);
                                    }
                                    ParentToChild::Focus { section, guide } => {
                                        let handle_focus = rx_app.clone();
                                        let _ = rx_app.run_on_main_thread(move || {
                                            if let Some(win) = handle_focus
                                                .get_webview_window(SETTINGS_WINDOW_LABEL)
                                            {
                                                if let Some(sec) =
                                                    commands::sanitize_settings_section(
                                                        section.as_deref(),
                                                    )
                                                {
                                                    let guide_str =
                                                        commands::sanitize_settings_guide(
                                                            guide.as_deref(),
                                                        )
                                                        .unwrap_or("");
                                                    let script = format!(
                                                        "window.dispatchEvent(new CustomEvent('pinex:navigate', {{ detail: {{ tab: '{sec}', guide: '{guide_str}' }} }}));"
                                                    );
                                                    let _ = win.eval(&script);
                                                }
                                                let _ = win.unminimize();
                                                let _ = win.show();
                                                let _ = win.set_focus();
                                            }
                                        });
                                    }
                                    ParentToChild::Close => {
                                        rx_app.exit(0);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                });

            let initial_cfg = rpc_for_setup
                .call::<HostAppConfig>("get_config", Value::Null)
                .unwrap_or_default();

            let theme_param = match initial_cfg.core.theme {
                ThemeSetting::System => "system",
                ThemeSetting::Light => "light",
                ThemeSetting::Dark => "dark",
            };
            let locale_param = match initial_cfg.core.language {
                LanguageSetting::Auto => "auto",
                LanguageSetting::En => "en",
                LanguageSetting::ZhCn => "zh-CN",
            };
            let platform_param = if cfg!(target_os = "macos") {
                "macos"
            } else {
                "windows"
            };

            let mut query_parts: Vec<String> = Vec::new();
            if let Some(tab) = commands::sanitize_settings_section(args.section.as_deref()) {
                query_parts.push(format!("tab={tab}"));
            }
            if let Some(guide) = commands::sanitize_settings_guide(args.guide.as_deref()) {
                query_parts.push(format!("guide={guide}"));
            }
            let url = if query_parts.is_empty() {
                String::from("index.html")
            } else {
                format!("index.html?{}", query_parts.join("&"))
            };

            let init_script = format!(
                "(function(){{\
                    var mode = '{theme_param}';\
                    var resolved = mode === 'system'\
                      ? (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')\
                      : mode;\
                    var apply = function(){{\
                      var root = document.documentElement;\
                      if (!root) return;\
                      root.setAttribute('data-theme', resolved);\
                      root.setAttribute('data-platform', '{platform_param}');\
                      root.classList.toggle('dark', resolved === 'dark');\
                      if ('{locale_param}' !== 'auto') {{ root.lang = '{locale_param}'; }}\
                    }};\
                    apply();\
                    document.addEventListener('DOMContentLoaded', apply, {{ once: true }});\
                }})();"
            );

            let mut builder = WebviewWindowBuilder::new(
                app,
                SETTINGS_WINDOW_LABEL,
                WebviewUrl::App(url.into()),
            )
            .title("Pinex Settings")
            .inner_size(980.0, 680.0)
            .min_inner_size(720.0, 560.0)
            .resizable(true)
            .center()
            .visible(true)
            .focused(true)
            .incognito(true)
            .initialization_script(&init_script);

            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .title_bar_style(TitleBarStyle::Overlay)
                    .hidden_title(true);
            }

            #[cfg(not(target_os = "macos"))]
            {
                let dark_bg = match initial_cfg.core.theme {
                    ThemeSetting::Dark => true,
                    ThemeSetting::Light => false,
                    ThemeSetting::System => tray::is_os_apps_dark_mode(),
                };
                let bg = if dark_bg {
                    tauri::window::Color(0x20, 0x20, 0x20, 0xFF)
                } else {
                    tauri::window::Color(0xF3, 0xF3, 0xF3, 0xFF)
                };
                builder = builder.decorations(false).shadow(true).background_color(bg);
            }

            let window = builder
                .build()
                .map_err(|err| format!("failed to build ephemeral settings window: {err}"))?;

            let exit_handle = app.handle().clone();
            window.on_window_event(move |event| {
                if let WindowEvent::Destroyed = event {
                    exit_handle.exit(0);
                }
            });

            if let Some(close_secs) = args.audit_close_after_secs
                && is_autostart_isolated()
            {
                let close_handle = app.handle().clone();
                let _ = thread::Builder::new()
                    .name("pinex-settings-audit-close".to_string())
                    .spawn(move || {
                        thread::sleep(Duration::from_secs(close_secs));
                        if let Some(win) =
                            close_handle.get_webview_window(SETTINGS_WINDOW_LABEL)
                        {
                            let _ = win.close();
                        }
                    });
            }

            let _ = window.set_focus();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            get_memory_stats,
            list_active_pins,
            close_all_pins,
            release_idle_pin_caches,
            get_history_items,
            get_history_preview,
            reveal_history_item,
            copy_history_original,
            pin_history_original,
            save_history_item_as,
            save_pin_as,
            save_clipboard_as,
            clear_history,
            get_platform_info,
            check_permissions,
            request_permission,
            open_permission_settings,
            reveal_app_in_finder,
            relaunch_app,
            get_tray_status,
            get_update_status,
            check_for_updates,
            install_update,
            cancel_update_download,
            open_releases_page,
            get_ocr_model_status,
            download_ocr_models,
            remove_ocr_models,
            trigger_capture,
            trigger_pin_clipboard,
            trigger_scroll_capture,
            toggle_recording,
            toggle_all_pins_clickthrough,
            open_settings_section,
            hide_tray_popup,
            quit_app,
            close_settings_window,
        ])
        .build(crate::app_context())
        .expect("error while building ephemeral pinex settings worker");

    app.run(|_, _| {});
    0
}

/// Runs the ephemeral Custom Tray Popover WebView child process (`--worker tray`).
///
/// Renders `index.html?view=tray` anchored cleanly under the macOS menu bar or above the Windows
/// taskbar, stays hidden from the Dock (`ActivationPolicy::Accessory`), and exits with code 0
/// on blur (after a 260 ms focus-bounce grace window), Esc, or any action trigger so idle RAM
/// stays strictly 0.0 MB.
pub fn run_tray_worker(args: TrayWorkerArgs) -> i32 {
    let rpc = Arc::new(ChildRpcClient::new());
    let rpc_for_setup = Arc::clone(&rpc);
    #[cfg(target_os = "macos")]
    let rpc_for_menu = Arc::clone(&rpc);

    let app = tauri::Builder::default()
        .enable_macos_default_menu(false)
        .manage(Arc::clone(&rpc))
        .on_menu_event(move |app, event| {
            #[cfg(target_os = "macos")]
            if event.id().as_ref() == WORKER_QUIT_MENU_ID {
                dispatch_worker_quit(app, &rpc_for_menu);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (app, event);
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                if let Ok(menu) = build_worker_macos_menu(app.handle()) {
                    let _ = app.set_menu(menu);
                }
            }

            let rx_rpc = Arc::clone(&rpc_for_setup);
            let rx_app = app.handle().clone();
            let _ = thread::Builder::new()
                .name("pinex-tray-parent-rx".to_string())
                .spawn(move || {
                    let stdin = std::io::stdin();
                    let mut reader = BufReader::new(stdin.lock());
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => {
                                rx_app.exit(0);
                                break;
                            }
                            Ok(_) => {
                                if let Some(msg) = decode_rpc_line::<ParentToChild>(&line) {
                                    match msg {
                                        ParentToChild::Response {
                                            id,
                                            ok,
                                            result,
                                            error,
                                        } => {
                                            let res = if ok {
                                                Ok(result)
                                            } else {
                                                Err(error.unwrap_or_else(|| {
                                                    "host RPC failed".to_string()
                                                }))
                                            };
                                            rx_rpc.complete(id, res);
                                        }
                                        ParentToChild::Focus { .. } => {}
                                        ParentToChild::Close => {
                                            rx_app.exit(0);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                });

            let initial_cfg = rpc_for_setup
                .call::<HostAppConfig>("get_config", Value::Null)
                .unwrap_or_default();

            let theme_param = match initial_cfg.core.theme {
                ThemeSetting::System => "system",
                ThemeSetting::Light => "light",
                ThemeSetting::Dark => "dark",
            };
            let locale_param = match initial_cfg.core.language {
                LanguageSetting::Auto => "auto",
                LanguageSetting::En => "en",
                LanguageSetting::ZhCn => "zh-CN",
            };
            let platform_param = if cfg!(target_os = "macos") {
                "macos"
            } else {
                "windows"
            };

            let init_script = format!(
                "(function(){{\
                    var mode = '{theme_param}';\
                    var resolved = mode === 'system'\
                      ? (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')\
                      : mode;\
                    var apply = function(){{\
                      var root = document.documentElement;\
                      if (!root) return;\
                      root.setAttribute('data-theme', resolved);\
                      root.setAttribute('data-platform', '{platform_param}');\
                      root.setAttribute('data-view', 'tray');\
                      root.classList.toggle('dark', resolved === 'dark');\
                      if ('{locale_param}' !== 'auto') {{ root.lang = '{locale_param}'; }}\
                    }};\
                    apply();\
                    document.addEventListener('DOMContentLoaded', apply, {{ once: true }});\
                }})();"
            );

            let mut tray_builder = WebviewWindowBuilder::new(
                app,
                TRAY_POPUP_LABEL,
                WebviewUrl::App("index.html?view=tray".into()),
            )
            .title("Pinex Tray")
            .inner_size(TRAY_POPUP_WIDTH, f64::from(args.height))
            .resizable(false)
            .decorations(false)
            .shadow(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible(false)
            .incognito(true)
            .initialization_script(&init_script);

            #[cfg(target_os = "macos")]
            {
                tray_builder = tray_builder.transparent(true);
            }

            #[cfg(not(target_os = "macos"))]
            {
                let dark_bg = match initial_cfg.core.theme {
                    ThemeSetting::Dark => true,
                    ThemeSetting::Light => false,
                    ThemeSetting::System => tray::is_os_apps_dark_mode(),
                };
                let bg = if dark_bg {
                    tauri::window::Color(0x2B, 0x2B, 0x2B, 0xFF)
                } else {
                    tauri::window::Color(0xF9, 0xF9, 0xF9, 0xFF)
                };
                tray_builder = tray_builder.background_color(bg);
            }

            let window = tray_builder
                .build()
                .map_err(|err| format!("failed to build ephemeral tray popover window: {err}"))?;

            let _ = window.set_position(PhysicalPosition::new(args.x, args.y));
            let _ = window.show();
            let _ = window.set_focus();

            let opened_at = Instant::now();
            let isolated_audit = is_autostart_isolated();
            let exit_handle = app.handle().clone();
            window.on_window_event(move |event| match event {
                WindowEvent::Focused(false) => {
                    if !isolated_audit && opened_at.elapsed() >= Duration::from_millis(260) {
                        exit_handle.exit(0);
                    }
                }
                WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => {
                    exit_handle.exit(0);
                }
                _ => {}
            });

            if let Some(close_secs) = args.audit_close_after_secs
                && isolated_audit
            {
                let close_handle = app.handle().clone();
                let _ = thread::Builder::new()
                    .name("pinex-tray-audit-close".to_string())
                    .spawn(move || {
                        thread::sleep(Duration::from_secs(close_secs));
                        close_handle.exit(0);
                    });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            get_memory_stats,
            list_active_pins,
            close_all_pins,
            release_idle_pin_caches,
            get_history_items,
            get_history_preview,
            reveal_history_item,
            copy_history_original,
            pin_history_original,
            save_history_item_as,
            save_pin_as,
            save_clipboard_as,
            clear_history,
            get_platform_info,
            check_permissions,
            request_permission,
            open_permission_settings,
            reveal_app_in_finder,
            relaunch_app,
            get_tray_status,
            get_update_status,
            check_for_updates,
            install_update,
            cancel_update_download,
            open_releases_page,
            get_ocr_model_status,
            download_ocr_models,
            remove_ocr_models,
            trigger_capture,
            trigger_pin_clipboard,
            trigger_scroll_capture,
            toggle_recording,
            toggle_all_pins_clickthrough,
            open_settings_section,
            hide_tray_popup,
            quit_app,
            close_settings_window,
        ])
        .build(crate::app_context())
        .expect("error while building ephemeral pinex tray worker");

    app.run(|_, _| {});
    0
}

// Re-export command names matching the exact frontend IPC contract (`src/lib/ipc.ts`).
#[tauri::command]
async fn get_config(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<HostAppConfig, String> {
    worker_get_config(rpc).await
}

#[tauri::command]
async fn save_config(
    rpc: State<'_, Arc<ChildRpcClient>>,
    config: HostAppConfig,
) -> Result<HostAppConfig, String> {
    worker_save_config(rpc, config).await
}

#[tauri::command]
async fn get_memory_stats(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_core::memory::MemorySnapshot, String> {
    worker_get_memory_stats(rpc).await
}

#[tauri::command]
async fn list_active_pins(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<Vec<pinex_native_ui::PinSummary>, String> {
    worker_list_active_pins(rpc).await
}

#[tauri::command]
async fn close_all_pins(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<usize, String> {
    worker_close_all_pins(rpc).await
}

#[tauri::command]
async fn release_idle_pin_caches(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_core::memory::MemorySnapshot, String> {
    worker_release_idle_pin_caches(rpc).await
}

#[tauri::command]
async fn get_history_items(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<Vec<pinex_core::history::HistoryEntry>, String> {
    worker_get_history_items(rpc).await
}

#[tauri::command]
async fn get_history_preview(
    rpc: State<'_, Arc<ChildRpcClient>>,
    id: String,
) -> Result<pinex_core::history::HistoryPreview, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call("get_history_preview", json!({ "id": id }))
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn reveal_history_item(
    rpc: State<'_, Arc<ChildRpcClient>>,
    id: String,
) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("reveal_history_item", json!({ "id": id }))
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn copy_history_original(
    rpc: State<'_, Arc<ChildRpcClient>>,
    id: String,
) -> Result<HistoryActionResult, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call("copy_history_original", json!({ "id": id }))
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn pin_history_original(
    rpc: State<'_, Arc<ChildRpcClient>>,
    id: String,
) -> Result<HistoryActionResult, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call("pin_history_original", json!({ "id": id }))
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn save_history_item_as(
    rpc: State<'_, Arc<ChildRpcClient>>,
    id: String,
) -> Result<Option<SaveAsResult>, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call_with_timeout(
            "save_history_item_as",
            json!({ "id": id }),
            Duration::from_secs(600),
        )
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn save_pin_as(
    rpc: State<'_, Arc<ChildRpcClient>>,
    pin_id: u64,
) -> Result<Option<SaveAsResult>, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call_with_timeout(
            "save_pin_as",
            json!({ "pin_id": pin_id }),
            Duration::from_secs(600),
        )
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn save_clipboard_as(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<Option<SaveAsResult>, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call_with_timeout(
            "save_clipboard_as",
            Value::Null,
            Duration::from_secs(600),
        )
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn clear_history(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    worker_clear_history(rpc).await
}

#[tauri::command]
async fn get_platform_info(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<PlatformInfoDto, String> {
    worker_get_platform_info(rpc).await
}

#[tauri::command]
async fn check_permissions(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<pinex_capture::PermissionStatus, String> {
    worker_check_permissions(rpc).await
}

#[tauri::command]
async fn request_permission(
    rpc: State<'_, Arc<ChildRpcClient>>,
    kind: PermissionKind,
) -> Result<pinex_capture::PermissionStatus, String> {
    let client = Arc::clone(rpc.inner());
    let params = serde_json::to_value(kind).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || client.call("request_permission", params))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn open_permission_settings(
    rpc: State<'_, Arc<ChildRpcClient>>,
    kind: PermissionKind,
) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let params = serde_json::to_value(kind).map_err(|e| e.to_string())?;
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("open_permission_settings", params)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn reveal_app_in_finder(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("reveal_app_in_finder", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn relaunch_app(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value =
        tauri::async_runtime::spawn_blocking(move || client.call("relaunch_app", Value::Null))
            .await
            .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn get_tray_status(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<TrayStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_tray_status", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn get_update_status(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<UpdateStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_update_status", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn check_for_updates(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<UpdateStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("check_for_updates", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn install_update(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<UpdateStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("install_update", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn cancel_update_download(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<UpdateStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("cancel_update_download", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn open_releases_page(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("open_releases_page", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn get_ocr_model_status(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<OcrModelStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("get_ocr_model_status", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn download_ocr_models(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<OcrModelStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("download_ocr_models", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn remove_ocr_models(
    rpc: State<'_, Arc<ChildRpcClient>>,
) -> Result<OcrModelStatusDto, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || client.call("remove_ocr_models", Value::Null))
        .await
        .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn trigger_capture(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    worker_trigger_capture(rpc).await
}

#[tauri::command]
async fn trigger_pin_clipboard(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    worker_trigger_pin_clipboard(rpc).await
}

#[tauri::command]
async fn trigger_scroll_capture(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("trigger_scroll_capture", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn toggle_recording(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value =
        tauri::async_runtime::spawn_blocking(move || client.call("toggle_recording", Value::Null))
            .await
            .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn toggle_all_pins_clickthrough(rpc: State<'_, Arc<ChildRpcClient>>) -> Result<bool, String> {
    let client = Arc::clone(rpc.inner());
    tauri::async_runtime::spawn_blocking(move || {
        client.call("toggle_all_pins_clickthrough", Value::Null)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))?
}

#[tauri::command]
async fn open_settings_section(
    rpc: State<'_, Arc<ChildRpcClient>>,
    section: Option<String>,
    guide: Option<String>,
) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let params = json!({ "section": section, "guide": guide });
    let _: Value = tauri::async_runtime::spawn_blocking(move || {
        client.call("open_settings_section", params)
    })
    .await
    .map_err(|e| format!("rpc join error: {e}"))??;
    Ok(())
}

#[tauri::command]
async fn hide_tray_popup(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(TRAY_POPUP_LABEL) {
        let _ = window.close();
    }
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn quit_app(app: AppHandle, rpc: State<'_, Arc<ChildRpcClient>>) -> Result<(), String> {
    let client = Arc::clone(rpc.inner());
    let _: Value =
        tauri::async_runtime::spawn_blocking(move || client.call("quit_app", Value::Null))
            .await
            .map_err(|e| format!("rpc join error: {e}"))??;
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn close_settings_window(app: AppHandle) -> Result<(), String> {
    worker_close_settings_window(app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_line_framing_roundtrips_and_ignores_noise() {
        let req = RpcRequest {
            id: 7,
            method: "get_memory_stats".to_string(),
            params: Value::Null,
        };
        let mut buf = Vec::new();
        write_rpc_line(&mut buf, &req).expect("write rpc line");
        let text = String::from_utf8(buf).expect("utf8");
        let parsed: RpcRequest = decode_rpc_line(&text).expect("decode rpc");
        assert_eq!(parsed.id, 7);
        assert_eq!(parsed.method, "get_memory_stats");
        assert!(decode_rpc_line::<RpcRequest>("random stdout log line\n").is_none());
    }

    #[test]
    fn parses_settings_worker_cli_flags() {
        let args: Vec<String> = [
            "--worker",
            "settings",
            "--section",
            "memory",
            "--audit-close-secs=3",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let parsed = parse_settings_worker_args(&args);
        assert_eq!(parsed.section.as_deref(), Some("memory"));
        assert_eq!(parsed.audit_close_after_secs, Some(3));
    }
}
