//! Cross-platform (macOS + Windows) Tauri v2 in-app auto-updater manager.
//!
//! Executes strictly inside the lightweight tray host process so ephemeral `--worker settings`
//! and `--worker tray` WebViews query and trigger updates over stdio JSON-RPC with zero
//! persistent WebView or TLS overhead when idle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::autostart;
use crate::native_bridge;
use crate::state::HostState;
use crate::tray;

/// Canonical GitHub Releases URL for manual downloads and Portable Mode updates.
pub const RELEASES_PAGE_URL: &str = "https://github.com/Nexusyyan/pinex/releases";

/// Lifecycle phase of the cross-platform auto-updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Error,
}

/// Serializable update status snapshot exposed to Settings and Tray UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatusDto {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_notes: Option<String>,
    pub published_at: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
    pub checked_at_ms: Option<u64>,
    pub can_install_in_app: bool,
}

impl UpdateStatusDto {
    /// Creates an idle status snapshot for the running binary version and install mode.
    #[must_use]
    pub fn idle(current_version: impl Into<String>, can_install_in_app: bool) -> Self {
        Self {
            phase: UpdatePhase::Idle,
            current_version: current_version.into(),
            latest_version: None,
            release_notes: None,
            published_at: None,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            checked_at_ms: None,
            can_install_in_app,
        }
    }
}

/// Thread-safe host updater coordinator caching the verified pending release handle.
pub struct UpdaterManager {
    status: Mutex<UpdateStatusDto>,
    pending: tokio::sync::Mutex<Option<Update>>,
    busy: AtomicBool,
}

impl UpdaterManager {
    /// Initializes an idle updater manager.
    ///
    /// Portable Mode (`portable.json` next to the executable) keeps update checking active
    /// while routing installation to the GitHub Releases page so installers never overwrite a
    /// portable directory unexpectedly.
    #[must_use]
    pub fn new(current_version: impl Into<String>, portable_mode: bool) -> Self {
        Self {
            status: Mutex::new(UpdateStatusDto::idle(current_version, !portable_mode)),
            pending: tokio::sync::Mutex::new(None),
            busy: AtomicBool::new(false),
        }
    }

    /// Returns a cloned snapshot of the current update status.
    #[must_use]
    pub fn snapshot(&self) -> UpdateStatusDto {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| UpdateStatusDto::idle(env!("CARGO_PKG_VERSION"), true))
    }

    /// Returns the newly discovered version string when an update is available.
    #[must_use]
    pub fn available_version(&self) -> Option<String> {
        let snap = self.snapshot();
        if snap.phase == UpdatePhase::Available {
            snap.latest_version
        } else {
            None
        }
    }

    fn update_status(&self, f: impl FnOnce(&mut UpdateStatusDto)) -> UpdateStatusDto {
        match self.status.lock() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => UpdateStatusDto::idle(env!("CARGO_PKG_VERSION"), true),
        }
    }
}

/// Starts a non-blocking update check against GitHub Releases (`latest.json`).
///
/// Returns the immediate status snapshot (`phase: Checking` or current in-flight state) so
/// Settings RPC calls never block the worker reader thread.
pub fn start_check_for_updates(
    app: &AppHandle,
    state: &Arc<HostState>,
    silent: bool,
) -> UpdateStatusDto {
    if state.updater.busy.swap(true, Ordering::AcqRel) {
        return state.updater.snapshot();
    }

    let immediate = state.updater.update_status(|st| {
        st.phase = UpdatePhase::Checking;
        st.error = None;
        st.downloaded_bytes = 0;
        st.total_bytes = None;
    });

    let app_handle = app.clone();
    let host = Arc::clone(state);
    tauri::async_runtime::spawn(async move {
        let _guard = BusyResetGuard(&host.updater.busy);
        run_check_task(&app_handle, &host, silent).await;
    });

    immediate
}

/// Schedules a single low-overhead startup update check after a calm delay so cold boot RSS
/// and launch latency remain unaffected.
pub fn schedule_startup_check(app: AppHandle, state: Arc<HostState>) {
    if autostart::is_autostart_isolated() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(18)).await;
        if state.is_quitting() {
            return;
        }
        let enabled = state
            .get_config()
            .map(|c| c.core.auto_check_updates)
            .unwrap_or(true);
        if !enabled {
            return;
        }
        let _ = start_check_for_updates(&app, &state, true);
    });
}

/// Starts a non-blocking signed download, verification, installation, and relaunch.
pub fn start_install_update(
    app: &AppHandle,
    state: &Arc<HostState>,
) -> Result<UpdateStatusDto, String> {
    let snap = state.updater.snapshot();
    if !snap.can_install_in_app {
        open_releases_page()?;
        return Ok(snap);
    }

    if autostart::is_autostart_isolated() {
        tracing::info!("skipping in-app update install while PINEX_DATA_DIR isolation is active");
        return Ok(snap);
    }

    if state.updater.busy.swap(true, Ordering::AcqRel) {
        return Ok(state.updater.snapshot());
    }

    let immediate = state.updater.update_status(|st| {
        st.phase = UpdatePhase::Downloading;
        st.downloaded_bytes = 0;
        st.total_bytes = None;
        st.error = None;
    });

    let app_handle = app.clone();
    let host = Arc::clone(state);
    tauri::async_runtime::spawn(async move {
        let _guard = BusyResetGuard(&host.updater.busy);
        run_install_task(&app_handle, &host).await;
    });

    Ok(immediate)
}

/// Opens the public GitHub Releases page in the user's default browser.
pub fn open_releases_page() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/open")
            .arg(RELEASES_PAGE_URL)
            .status()
            .map_err(|err| format!("failed to open releases page: {err}"))?;
        if !status.success() {
            return Err(format!("open exited with {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", RELEASES_PAGE_URL])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|err| format!("failed to open releases page: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(())
    }
}

async fn run_check_task(app: &AppHandle, state: &Arc<HostState>, silent: bool) {
    let checked_at = now_epoch_ms();
    let updater = match app.updater() {
        Ok(u) => u,
        Err(err) => {
            tracing::warn!(error = %err, "updater plugin unavailable");
            state.updater.update_status(|st| {
                st.checked_at_ms = Some(checked_at);
                if silent {
                    st.phase = UpdatePhase::Idle;
                    st.error = None;
                } else {
                    st.phase = UpdatePhase::Error;
                    st.error = Some(format_updater_error(&err.to_string()));
                }
            });
            return;
        }
    };

    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            let notes = update
                .body
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let published_at = update.date.map(|d| d.to_string());
            {
                let mut slot = state.updater.pending.lock().await;
                *slot = Some(update);
            }
            state.updater.update_status(|st| {
                st.phase = UpdatePhase::Available;
                st.latest_version = Some(version.clone());
                st.release_notes = notes;
                st.published_at = published_at;
                st.downloaded_bytes = 0;
                st.total_bytes = None;
                st.error = None;
                st.checked_at_ms = Some(checked_at);
            });
            tracing::info!(version = %version, "new Pinex update available");
            tray::refresh_tray_status(app);
        }
        Ok(None) => {
            {
                let mut slot = state.updater.pending.lock().await;
                *slot = None;
            }
            state.updater.update_status(|st| {
                st.phase = if silent {
                    UpdatePhase::Idle
                } else {
                    UpdatePhase::UpToDate
                };
                st.latest_version = None;
                st.release_notes = None;
                st.published_at = None;
                st.downloaded_bytes = 0;
                st.total_bytes = None;
                st.error = None;
                st.checked_at_ms = Some(checked_at);
            });
            tray::refresh_tray_status(app);
        }
        Err(err) => {
            let msg = format_updater_error(&err.to_string());
            tracing::warn!(error = %err, silent, "update check failed");
            state.updater.update_status(|st| {
                st.checked_at_ms = Some(checked_at);
                if silent {
                    st.phase = UpdatePhase::Idle;
                    st.error = None;
                } else {
                    st.phase = UpdatePhase::Error;
                    st.error = Some(msg);
                }
            });
        }
    }
}

async fn run_install_task(app: &AppHandle, state: &Arc<HostState>) {
    let cached = {
        let mut slot = state.updater.pending.lock().await;
        slot.take()
    };

    let update = match cached {
        Some(u) => u,
        None => {
            let updater = match app.updater() {
                Ok(u) => u,
                Err(err) => {
                    state.updater.update_status(|st| {
                        st.phase = UpdatePhase::Error;
                        st.error = Some(format_updater_error(&err.to_string()));
                    });
                    return;
                }
            };
            match updater.check().await {
                Ok(Some(u)) => u,
                Ok(None) => {
                    state.updater.update_status(|st| {
                        st.phase = UpdatePhase::UpToDate;
                        st.latest_version = None;
                        st.error = None;
                        st.checked_at_ms = Some(now_epoch_ms());
                    });
                    return;
                }
                Err(err) => {
                    state.updater.update_status(|st| {
                        st.phase = UpdatePhase::Error;
                        st.error = Some(format_updater_error(&err.to_string()));
                    });
                    return;
                }
            }
        }
    };

    let progress_host = Arc::clone(state);
    let finish_host = Arc::clone(state);
    let install_res = update
        .download_and_install(
            move |chunk_len, content_len| {
                progress_host.updater.update_status(|st| {
                    st.phase = UpdatePhase::Downloading;
                    st.downloaded_bytes = st.downloaded_bytes.saturating_add(chunk_len as u64);
                    if let Some(total) = content_len {
                        st.total_bytes = Some(total);
                    }
                });
            },
            move || {
                finish_host.updater.update_status(|st| {
                    st.phase = UpdatePhase::Installing;
                });
            },
        )
        .await;

    match install_res {
        Ok(()) => {
            tracing::info!("signed update installed successfully; restarting Pinex");
            state.mark_quitting();
            native_bridge::close_scroll_hud(app);
            native_bridge::close_ocr_panel(app);
            native_bridge::close_capture_overlay(app);
            native_bridge::close_all_pin_windows(app);
            state.shutdown();
            app.restart();
        }
        Err(err) => {
            tracing::warn!(error = %err, "update download/install failed");
            state.updater.update_status(|st| {
                st.phase = UpdatePhase::Error;
                st.error = Some(format_updater_error(&err.to_string()));
            });
        }
    }
}

struct BusyResetGuard<'a>(&'a AtomicBool);

impl Drop for BusyResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_updater_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Update service temporarily unreachable".to_string();
    }
    if trimmed.len() > 220 {
        format!("{}...", &trimmed[..217])
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_manager_tracks_portable_mode_and_available_version() {
        let standard = UpdaterManager::new("0.1.0", false);
        let snap = standard.snapshot();
        assert_eq!(snap.phase, UpdatePhase::Idle);
        assert_eq!(snap.current_version, "0.1.0");
        assert!(snap.can_install_in_app);
        assert_eq!(standard.available_version(), None);

        standard.update_status(|st| {
            st.phase = UpdatePhase::Available;
            st.latest_version = Some("0.2.0".to_string());
        });
        assert_eq!(standard.available_version().as_deref(), Some("0.2.0"));

        let portable = UpdaterManager::new("0.1.0", true);
        assert!(!portable.snapshot().can_install_in_app);
    }

    #[test]
    fn update_status_dto_roundtrips_json() {
        let dto = UpdateStatusDto {
            phase: UpdatePhase::Downloading,
            current_version: "0.1.0".to_string(),
            latest_version: Some("0.2.0".to_string()),
            release_notes: Some("Cross-platform parity".to_string()),
            published_at: Some("2026-11-30T00:00:00Z".to_string()),
            downloaded_bytes: 2_097_152,
            total_bytes: Some(8_388_608),
            error: None,
            checked_at_ms: Some(1_700_000_000_000),
            can_install_in_app: true,
        };
        let json = serde_json::to_string(&dto).expect("serialize dto");
        let parsed: UpdateStatusDto = serde_json::from_str(&json).expect("deserialize dto");
        assert_eq!(parsed, dto);
    }
}
