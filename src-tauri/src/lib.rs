//! pinex Tauri v2 desktop host wiring zero-WebView tray, native capture overlays,
//! floating pins, ephemeral OCR/Record workers, and the hard-destroyed Settings WebView.

pub mod agent_core;
pub mod autostart;
pub mod cli;
pub mod commands;
pub mod logging;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod native_bridge;
pub mod ocr_models;
pub mod save_dialog;
pub mod settings_worker;
pub mod state;
pub mod tray;
pub mod updater;

use std::fs;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use pinex_core::config::{
    DataDirResolution, ENV_DATA_DIR, ENV_PROFILE, log_dir_in, resolve_data_dir_info,
};
use tauri::{Manager, RunEvent};
use tauri_plugin_global_shortcut::ShortcutState;

use crate::cli::DesktopLaunchOptions;
use crate::logging::ProfileInstanceLock;
use crate::state::{HostState, load_host_config_or_recover, save_host_config_to};

pub(crate) fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Boots the pinex desktop host with default tray-only options.
pub fn run() {
    run_with_options(DesktopLaunchOptions::default());
}

/// Boots the pinex desktop host with explicit CLI options (always tray-only unless
/// `--open-settings` / `--audit-settings` is passed alongside `--profile` / `PINEX_PROFILE` / `PINEX_DATA_DIR`).
pub fn run_with_options(options: DesktopLaunchOptions) {
    let resolution = if let Some(ref profile_dir) = options.profile {
        // Propagate explicit `--profile` to spawned ephemeral child workers (`--worker settings|tray|ocr|record`)
        // before spawning any background threads.
        // SAFETY: Called on the main thread before Tauri or worker threads start.
        unsafe {
            std::env::set_var(ENV_PROFILE, profile_dir);
            std::env::set_var(ENV_DATA_DIR, profile_dir);
        }
        DataDirResolution {
            path: profile_dir.clone(),
            portable_mode: false,
            from_env: true,
        }
    } else {
        match resolve_data_dir_info() {
            Ok(res) => res,
            Err(err) => {
                eprintln!("[pinex] failed to resolve data directory: {err}");
                return;
            }
        }
    };

    if let Err(err) = fs::create_dir_all(&resolution.path) {
        eprintln!(
            "[pinex] failed to create data directory '{}': {err}",
            resolution.path.display()
        );
        return;
    }

    let _log_guard = logging::init_logging(&log_dir_in(&resolution.path));

    let instance_lock = match ProfileInstanceLock::try_acquire(&resolution.path) {
        Ok(Some(lock)) => Arc::new(Mutex::new(Some(lock))),
        Ok(None) => {
            tracing::warn!(
                profile = %resolution.path.display(),
                "another Pinex desktop instance is already running for this profile"
            );
            return;
        }
        Err(err) => {
            tracing::warn!(
                profile = %resolution.path.display(),
                error = %err,
                "failed to create profile instance lock; continuing"
            );
            Arc::new(Mutex::new(None))
        }
    };

    let setup_resolution = resolution.clone();
    let setup_lock = Arc::clone(&instance_lock);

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

            let resolution = setup_resolution;
            fs::create_dir_all(&resolution.path)?;

            // Allow asset protocol reads under the active data directory (including Portable Mode
            // and isolated profile sessions) for opt-in history thumbnails.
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

            // Reconcile OS Launch-at-Login (strictly no-op when isolated via --profile / PINEX_PROFILE / PINEX_DATA_DIR).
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

            // Low-power background sweep compressing idle pin buffers and refreshing lock telemetry.
            let sweep_state = Arc::clone(&host_state);
            let sweep_handle = app.handle().clone();
            let sweep_lock = Arc::clone(&setup_lock);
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
                        let snap = sweep_state.memory_snapshot();
                        if let Ok(guard) = sweep_lock.lock()
                            && let Some(lock) = guard.as_ref()
                        {
                            lock.update_runtime_state(
                                snap.active_pins,
                                snap.settings_webview_open,
                                sweep_state.is_recording(),
                            );
                        }
                    }
                });

            // Isolated QA / visual audit flag: opens Settings or Custom Tray only when isolated.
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

    app.run(move |app_handle, event| match event {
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
            if let Ok(mut guard) = instance_lock.lock() {
                let _ = guard.take();
            }
            let _ = &_log_guard;
        }
        _ => {}
    });
}
