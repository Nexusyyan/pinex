// Prevents an extra console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match prtsc_tools_lib::cli::parse_launch_mode(&args) {
        prtsc_tools_lib::cli::LaunchMode::OcrWorker { idle_ttl_secs } => {
            let exit_code = prtsc_ocr::worker::run_ocr_worker(idle_ttl_secs);
            std::process::exit(exit_code);
        }
        prtsc_tools_lib::cli::LaunchMode::RecordWorker(worker_args) => {
            let exit_code = match prtsc_record::worker::parse_record_worker_args(&worker_args) {
                Ok(parsed) => prtsc_record::worker::run_record_worker(parsed),
                Err(err) => {
                    eprintln!("[prtsc-tools] invalid record worker arguments: {err}");
                    2
                }
            };
            std::process::exit(exit_code);
        }
        prtsc_tools_lib::cli::LaunchMode::SettingsWorker(worker_args) => {
            let parsed = prtsc_tools_lib::settings_worker::parse_settings_worker_args(&worker_args);
            let exit_code = prtsc_tools_lib::settings_worker::run_settings_worker(parsed);
            std::process::exit(exit_code);
        }
        prtsc_tools_lib::cli::LaunchMode::Desktop(options) => {
            prtsc_tools_lib::run_with_options(options);
        }
    }
}
