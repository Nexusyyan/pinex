// Prevents an extra console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(target_os = "windows")]
    pinex_capture::windows::ensure_per_monitor_dpi_aware();

    let args: Vec<String> = std::env::args().collect();
    match pinex_lib::cli::parse_launch_mode(&args) {
        pinex_lib::cli::LaunchMode::OcrWorker { idle_ttl_secs } => {
            let exit_code = pinex_ocr::worker::run_ocr_worker(idle_ttl_secs);
            std::process::exit(exit_code);
        }
        pinex_lib::cli::LaunchMode::RecordWorker(worker_args) => {
            let exit_code = match pinex_record::worker::parse_record_worker_args(&worker_args) {
                Ok(parsed) => pinex_record::worker::run_record_worker(parsed),
                Err(err) => {
                    eprintln!("[pinex] invalid record worker arguments: {err}");
                    2
                }
            };
            std::process::exit(exit_code);
        }
        pinex_lib::cli::LaunchMode::SettingsWorker(worker_args) => {
            let parsed = pinex_lib::settings_worker::parse_settings_worker_args(&worker_args);
            let exit_code = pinex_lib::settings_worker::run_settings_worker(parsed);
            std::process::exit(exit_code);
        }
        pinex_lib::cli::LaunchMode::TrayWorker(worker_args) => {
            let parsed = pinex_lib::settings_worker::parse_tray_worker_args(&worker_args);
            let exit_code = pinex_lib::settings_worker::run_tray_worker(parsed);
            std::process::exit(exit_code);
        }
        pinex_lib::cli::LaunchMode::ApplyUpdateWorker(worker_args) => {
            let exit_code = pinex_lib::updater::run_apply_update_worker(&worker_args);
            std::process::exit(exit_code);
        }
        pinex_lib::cli::LaunchMode::Desktop(options) => {
            pinex_lib::run_with_options(options);
        }
    }
}
