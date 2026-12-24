// Prevents an extra console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(target_os = "windows")]
fn attach_parent_console_if_needed(args: &[String]) {
    if !pinex_lib::cli::should_attach_windows_console(args) {
        return;
    }
    // SAFETY: Attaching to the parent terminal console (when launched from cmd/PowerShell)
    // is safe for non-MCP CLI subcommands and silently no-ops when no parent console exists.
    unsafe {
        let _ = windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    #[cfg(target_os = "windows")]
    attach_parent_console_if_needed(&args);

    match pinex_lib::cli::parse_launch_mode(&args) {
        pinex_lib::cli::LaunchMode::OcrWorker { idle_ttl_secs } => {
            #[cfg(target_os = "windows")]
            pinex_capture::windows::ensure_per_monitor_dpi_aware();
            let code = pinex_ocr::worker::run_ocr_worker(idle_ttl_secs);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        pinex_lib::cli::LaunchMode::RecordWorker(worker_args) => {
            #[cfg(target_os = "windows")]
            pinex_capture::windows::ensure_per_monitor_dpi_aware();
            let code = match pinex_record::worker::parse_record_worker_args(&worker_args) {
                Ok(parsed) => pinex_record::worker::run_record_worker(parsed),
                Err(err) => {
                    eprintln!("[pinex] invalid record worker arguments: {err}");
                    2
                }
            };
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        pinex_lib::cli::LaunchMode::SettingsWorker(worker_args) => {
            #[cfg(target_os = "windows")]
            pinex_capture::windows::ensure_per_monitor_dpi_aware();
            let parsed = pinex_lib::settings_worker::parse_settings_worker_args(&worker_args);
            let code = pinex_lib::settings_worker::run_settings_worker(parsed);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        pinex_lib::cli::LaunchMode::TrayWorker(worker_args) => {
            #[cfg(target_os = "windows")]
            pinex_capture::windows::ensure_per_monitor_dpi_aware();
            let parsed = pinex_lib::settings_worker::parse_tray_worker_args(&worker_args);
            let code = pinex_lib::settings_worker::run_tray_worker(parsed);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        pinex_lib::cli::LaunchMode::ApplyUpdateWorker(worker_args) => {
            let code = pinex_lib::updater::run_apply_update_worker(&worker_args);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        pinex_lib::cli::LaunchMode::Headless(cli) => pinex_lib::cli::execute_headless(*cli),
        pinex_lib::cli::LaunchMode::ClapExit(err) => {
            let _ = err.print();
            let code = err.exit_code();
            ExitCode::from(u8::try_from(code).unwrap_or(2))
        }
        pinex_lib::cli::LaunchMode::Desktop(options) => {
            #[cfg(target_os = "windows")]
            pinex_capture::windows::ensure_per_monitor_dpi_aware();
            pinex_lib::run_with_options(options);
            ExitCode::SUCCESS
        }
    }
}
