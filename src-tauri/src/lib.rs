//! prtsc-tools Tauri v2 desktop host wiring zero-WebView tray, native capture overlays,
//! floating pins, ephemeral OCR/Record workers, and the hard-destroyed Settings WebView.

pub mod autostart;
pub mod cli;
pub mod commands;
pub mod native_bridge;
pub mod settings_worker;
pub mod state;
pub mod tray;

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use prtsc_core::config::resolve_data_dir_info;
use tauri::{Manager, RunEvent};
use tauri_plugin_global_shortcut::ShortcutState;

use crate::cli::DesktopLaunchOptions;
use crate::state::{HostState, load_host_config_from, save_host_config_to};

pub(crate) fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Boots the prtsc-tools desktop host with default tray-only options.
pub fn run() {
    run_with_options(DesktopLaunchOptions::default());
}

/// Boots the prtsc-tools desktop host with explicit CLI options (always tray-only unless
/// `--open-settings` / `--audit-settings` is passed alongside `PRTSC_DATA_DIR`).
pub fn run_with_options(options: DesktopLaunchOptions) {
    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed
                        && let Some(state) = app.try_state::<Arc<HostState>>()
                        && let Some(action) = state.resolve_shortcut(shortcut)
                    {
                        commands::dispatch_hotkey_action(app, action);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            // Keep macOS tray-only without cluttering the Dock.
            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            let resolution = resolve_data_dir_info()
                .map_err(|err| format!("failed to resolve data directory: {err}"))?;
            fs::create_dir_all(&resolution.path)?;

            // Allow asset protocol reads under the active data directory (including Portable Mode
            // and isolated PRTSC_DATA_DIR sessions) for opt-in history thumbnails.
            let _ = app
                .asset_protocol_scope()
                .allow_directory(&resolution.path, true);

            let config_file = prtsc_core::config::config_path_in(&resolution.path);
            let config = load_host_config_from(&resolution.path).unwrap_or_default();
            if !config_file.exists() {
                let _ = save_host_config_to(&resolution.path, &config);
            }

            // Reconcile OS Launch-at-Login (strictly no-op when PRTSC_DATA_DIR is set).
            if let Err(err) = autostart::sync_launch_at_login(config.core.launch_at_login) {
                tracing::warn!(error = %err, "failed to reconcile launch_at_login on startup");
            }

            let capture_backend = prtsc_capture::default_backend();
            let host_state = Arc::new(HostState::new(resolution, config.clone(), capture_backend));

            // Register configured global shortcuts gracefully without panicking on conflicts.
            commands::register_all_hotkeys(app.handle(), &host_state, &config.core.hotkeys);

            app.manage(Arc::clone(&host_state));
            tray::setup_tray(app.handle())?;

            // Low-power background sweep compressing idle pin buffers without waking when idle.
            let sweep_state = Arc::clone(&host_state);
            let sweep_handle = app.handle().clone();
            let _ = thread::Builder::new()
                .name("prtsc-idle-pin-sweep".to_string())
                .spawn(move || {
                    while !sweep_state.is_quitting() {
                        thread::sleep(Duration::from_secs(15));
                        if sweep_state.is_quitting() {
                            break;
                        }
                        if sweep_state.sweep_idle_pins() > 0 {
                            tray::refresh_tray_status(&sweep_handle);
                        }
                    }
                });

            // Isolated QA / visual audit flag: opens Settings window only when PRTSC_DATA_DIR is set.
            if options.should_open_settings_on_boot() {
                let section = options.settings_section.as_deref();
                if let Err(err) = commands::open_or_focus_settings_with_audit(
                    app.handle(),
                    section,
                    options.audit_close_after_secs,
                ) {
                    tracing::warn!(error = %err, "failed to open settings on isolated boot");
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_config,
            commands::save_config,
            commands::get_memory_stats,
            commands::list_active_pins,
            commands::close_all_pins,
            commands::release_idle_pin_caches,
            commands::get_history_items,
            commands::clear_history,
            commands::get_platform_info,
            commands::check_permissions,
            commands::trigger_capture,
            commands::trigger_pin_clipboard,
            commands::close_settings_window,
        ])
        .build(app_context())
        .expect("error while building prtsc-tools desktop host");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            let quitting = app_handle
                .try_state::<Arc<HostState>>()
                .is_some_and(|state| state.is_quitting());
            if !quitting {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            if let Some(state) = app_handle.try_state::<Arc<HostState>>() {
                state.shutdown();
            }
        }
        _ => {}
    });
}
