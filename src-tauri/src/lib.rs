//! pinex Tauri v2 desktop host wiring zero-WebView tray, native capture overlays,
//! floating pins, ephemeral OCR/Record workers, and the hard-destroyed Settings WebView.

pub mod autostart;
pub mod cli;
pub mod commands;
pub mod native_bridge;
pub mod ocr_models;
pub mod save_dialog;
pub mod settings_worker;
pub mod state;
pub mod tray;
pub mod updater;

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use pinex_core::config::resolve_data_dir_info;
use tauri::{Manager, RunEvent};
use tauri_plugin_global_shortcut::ShortcutState;

use crate::cli::DesktopLaunchOptions;
use crate::state::{HostState, load_host_config_or_recover, save_host_config_to};

pub(crate) fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Boots the pinex desktop host with default tray-only options.
pub fn run() {
    run_with_options(DesktopLaunchOptions::default());
}

/// Boots the pinex desktop host with explicit CLI options (always tray-only unless
/// `--open-settings` / `--audit-settings` is passed alongside `PINEX_DATA_DIR`).
pub fn run_with_options(options: DesktopLaunchOptions) {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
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
            // and isolated PINEX_DATA_DIR sessions) for opt-in history thumbnails.
            let _ = app
                .asset_protocol_scope()
                .allow_directory(&resolution.path, true);

            let config_file = pinex_core::config::config_path_in(&resolution.path);
            let (config, config_warning) = load_host_config_or_recover(&resolution.path);
            if !config_file.exists()
                && let Err(err) = save_host_config_to(&resolution.path, &config)
            {
                tracing::warn!(error = %err, "failed to write initial config.json");
            }

            // Reconcile OS Launch-at-Login (strictly no-op when PINEX_DATA_DIR is set).
            if let Err(err) = autostart::sync_launch_at_login(config.core.launch_at_login) {
                tracing::warn!(error = %err, "failed to reconcile launch_at_login on startup");
            }

            let capture_backend = pinex_capture::default_backend();
            let host_state = Arc::new(HostState::new(resolution, config.clone(), capture_backend));
            if let Some(warn) = config_warning {
                host_state.record_last_error(warn);
            }

            // Register configured global shortcuts gracefully without panicking on conflicts.
            commands::register_all_hotkeys(app.handle(), &host_state, &config.core.hotkeys);

            app.manage(Arc::clone(&host_state));
            tray::setup_tray(app.handle())?;
            updater::cleanup_stale_updater_files();
            updater::consume_and_notify_last_update_result(app.handle(), &host_state);
            updater::schedule_startup_check(app.handle().clone(), Arc::clone(&host_state));

            // Low-power background sweep compressing idle pin buffers without waking when idle.
            let sweep_state = Arc::clone(&host_state);
            let sweep_handle = app.handle().clone();
            let _ = thread::Builder::new()
                .name("pinex-idle-pin-sweep".to_string())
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

            // Isolated QA / visual audit flag: opens Settings or Custom Tray only when PINEX_DATA_DIR is set.
            if options.should_open_settings_on_boot() {
                let section = options.settings_section.as_deref();
                if let Err(err) = commands::open_or_focus_settings_with_audit(
                    app.handle(),
                    section,
                    options.audit_close_after_secs,
                ) {
                    tracing::warn!(error = %err, "failed to open settings on isolated boot");
                }
            } else if options.should_open_tray_on_boot() {
                tray::open_tray_popup_for_audit(app.handle(), options.audit_close_after_secs);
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
            commands::get_history_preview,
            commands::reveal_history_item,
            commands::copy_history_original,
            commands::pin_history_original,
            commands::save_history_item_as,
            commands::save_pin_as,
            commands::save_clipboard_as,
            commands::clear_history,
            commands::get_platform_info,
            commands::check_permissions,
            commands::request_permission,
            commands::open_permission_settings,
            commands::reveal_app_in_finder,
            commands::relaunch_app,
            commands::get_tray_status,
            commands::get_update_status,
            commands::check_for_updates,
            commands::install_update,
            commands::cancel_update_download,
            commands::open_releases_page,
            commands::get_ocr_model_status,
            commands::download_ocr_models,
            commands::remove_ocr_models,
            commands::trigger_capture,
            commands::trigger_pin_clipboard,
            commands::trigger_scroll_capture,
            commands::toggle_recording,
            commands::toggle_all_pins_clickthrough,
            commands::open_settings_section,
            commands::hide_tray_popup,
            commands::quit_app,
            commands::close_settings_window,
        ])
        .build(app_context())
        .expect("error while building pinex desktop host");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            let quitting = app_handle
                .try_state::<Arc<HostState>>()
                .is_some_and(|state| state.is_quitting());
            if code.is_none() && !quitting {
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
