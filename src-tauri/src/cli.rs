//! Pre-GUI CLI argument parser for ephemeral worker short-circuiting, AI-First `--json`
//! subcommands, stdio MCP serving, and isolated desktop QA launches.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use pinex_core::config::resolve_data_dir_info;
use pinex_ocr::worker::parse_ocr_worker_idle_ttl;
use serde_json::{Value, json};

use crate::agent_core::{
    AppResult, ClearHistoryArgs, DebugBundleArgs, HistoryListArgs, OcrRecognizeArgs, PinexCore,
    Source, TailLogs, UpdateConfigArgs,
};
use crate::autostart::is_autostart_isolated;
use crate::logging;

/// Parsed launch options for the desktop tray host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopLaunchOptions {
    /// Optional explicit isolated profile directory (`--profile <DIR>` / `PINEX_PROFILE`).
    pub profile: Option<PathBuf>,
    /// Requests opening the ephemeral Settings window immediately after startup.
    /// Honored ONLY when isolated (`--profile`, `PINEX_PROFILE`, or `PINEX_DATA_DIR`).
    pub open_settings: bool,
    /// Requests opening the custom ephemeral Tray Popover immediately after startup.
    /// Honored ONLY when isolated (`--profile`, `PINEX_PROFILE`, or `PINEX_DATA_DIR`).
    pub open_tray: bool,
    /// Optional initial Settings tab (`general`, `hotkeys`, `memory`, etc.).
    pub settings_section: Option<String>,
    /// Optional auto-close delay in seconds for isolated QA teardown benchmarks
    /// (honored ONLY when isolated).
    pub audit_close_after_secs: Option<u64>,
}

impl DesktopLaunchOptions {
    /// Returns `true` only when `--open-settings`/`--audit-settings` was passed alongside
    /// profile isolation (preventing accidental WebView launch in normal desktop sessions).
    #[must_use]
    pub fn should_open_settings_on_boot(&self) -> bool {
        self.open_settings && (self.profile.is_some() || is_autostart_isolated())
    }

    /// Returns `true` only when `--open-tray`/`--audit-tray` was passed alongside profile isolation.
    #[must_use]
    pub fn should_open_tray_on_boot(&self) -> bool {
        self.open_tray && (self.profile.is_some() || is_autostart_isolated())
    }
}

/// Top-level `clap` CLI definition for headless AI-First subcommands and desktop launch flags.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "pinex",
    version,
    about = "Ultra-low-memory screenshot, annotation, pin, OCR, scroll-capture & recording tool"
)]
pub struct PinexCli {
    /// Emit a single machine-readable JSON envelope on stdout (`{"ok":true,"data":...}` / `{"ok":false,"error":{...}}`).
    #[arg(long, global = true)]
    pub json: bool,

    /// Isolated data/config/logs profile directory (also reads PINEX_PROFILE; PINEX_DATA_DIR alias supported).
    #[arg(long, global = true, env = "PINEX_PROFILE", value_name = "DIR")]
    pub profile: Option<PathBuf>,

    /// Isolated QA flag: open Settings on boot (ignored unless isolated).
    #[arg(long, alias = "audit-settings", hide = true)]
    pub open_settings: bool,

    /// Isolated QA flag: open custom Tray Popover on boot (ignored unless isolated).
    #[arg(long, alias = "audit-tray", hide = true)]
    pub open_tray: bool,

    /// Isolated QA flag: initial Settings tab.
    #[arg(long, hide = true)]
    pub section: Option<String>,

    /// Isolated QA flag: auto-close delay in seconds (1-60).
    #[arg(long, hide = true)]
    pub audit_close_secs: Option<u64>,

    #[command(subcommand)]
    pub cmd: Option<PinexCmd>,
}

/// Headless CLI subcommands executed before any GUI/Tauri subsystem initializes.
#[derive(Debug, Clone, Subcommand)]
pub enum PinexCmd {
    /// Fast read-only self-diagnostics with remediation hints.
    Doctor,
    /// Read-only redacted runtime, config, OCR, and tray state snapshot.
    Status,
    /// Tail structured JSONL log lines from `<profile>/logs`.
    Logs(TailLogs),
    /// Create a redacted zip diagnostic bundle for offline troubleshooting.
    DebugBundle(DebugBundleArgs),
    /// Inspect or safely update Pinex configuration.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Query or clear opt-in local screenshot history.
    #[command(subcommand)]
    History(HistoryCmd),
    /// Inspect OCR readiness or run offline OCR + QR recognition on an image file.
    #[command(subcommand)]
    Ocr(OcrCmd),
    /// Query active floating pin window telemetry.
    #[command(subcommand)]
    Pins(PinsCmd),
    /// Inspect in-app self-update channel and preflight readiness.
    #[command(subcommand)]
    Update(UpdateCmd),
    /// Serve the official Model Context Protocol (MCP) server on stdio.
    #[cfg(feature = "mcp")]
    Mcp {
        /// Print a ready-to-paste `mcpServers` JSON snippet pointing at this binary and exit.
        #[arg(long)]
        print_config: bool,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigCmd {
    /// Print the active sanitized Pinex configuration.
    Get,
    /// Update one or more settings atomically (supports --dry-run).
    Set(Box<UpdateConfigArgs>),
}

#[derive(Debug, Clone, Subcommand)]
pub enum HistoryCmd {
    /// List archived opt-in screenshot history items.
    List(HistoryListArgs),
    /// Destructively clear archived screenshot history (requires --confirm).
    Clear(ClearHistoryArgs),
}

#[derive(Debug, Clone, Subcommand)]
pub enum OcrCmd {
    /// Show OS-native OCR and optional PP-OCRv5 model pack readiness.
    Status,
    /// Run offline OCR and QR recognition on a local PNG, JPEG, or WebP file.
    Recognize(OcrRecognizeArgs),
}

#[derive(Debug, Clone, Subcommand)]
pub enum PinsCmd {
    /// Show active floating pin telemetry for the active profile.
    Status,
}

#[derive(Debug, Clone, Subcommand)]
pub enum UpdateCmd {
    /// Show current version, preflight install capability, and last apply result.
    Status,
}

/// Top-level execution mode decided BEFORE any Tauri/AppKit/Win32 GUI runtime initializes.
#[derive(Debug)]
pub enum LaunchMode {
    /// Ephemeral OCR + QR stdio worker (`--worker ocr [--idle-ttl N]`).
    OcrWorker { idle_ttl_secs: u64 },
    /// Ephemeral screen-recording worker (`--worker record ...`).
    RecordWorker(Vec<String>),
    /// Ephemeral Settings WebView child process (`--worker settings [--section <tab>]`).
    SettingsWorker(Vec<String>),
    /// Ephemeral Custom Tray Popover child process (`--worker tray --x N --y N`).
    TrayWorker(Vec<String>),
    /// Detached portable self-update swap helper (`--worker apply-update --plan <path>`).
    ApplyUpdateWorker(Vec<String>),
    /// Headless AI-First CLI or MCP subcommand parsed by `clap`.
    Headless(Box<PinexCli>),
    /// Clap help/version/usage exit (code 0 for `--help`/`--version`, code 2 for usage errors).
    ClapExit(clap::Error),
    /// Normal tray-only desktop host runtime.
    Desktop(DesktopLaunchOptions),
}

/// Decides whether Windows GUI-subsystem builds should call `AttachConsole(ATTACH_PARENT_PROCESS)`
/// before running CLI argument parsing.
///
/// Strictly returns `false` for:
/// - GUI desktop launches (no subcommand)
/// - Internal `--worker *` child processes
/// - `pinex mcp` stdio server sessions (whose stdin/stdout pipes belong to the MCP client)
#[must_use]
pub fn should_attach_windows_console(args: &[String]) -> bool {
    if args.len() <= 1 {
        return false;
    }

    let mut has_help_or_version = false;
    let mut has_print_config = false;
    let mut first_positional: Option<&str> = None;

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--worker" || arg.starts_with("--worker=") {
            return false;
        }
        if matches!(arg, "-h" | "--help" | "-V" | "--version") {
            has_help_or_version = true;
        } else if arg == "--print-config" {
            has_print_config = true;
        } else if matches!(arg, "--profile" | "--section" | "--audit-close-secs") {
            i += 1;
        } else if arg.starts_with("--profile=")
            || arg.starts_with("--section=")
            || arg.starts_with("--audit-close-secs=")
            || matches!(
                arg,
                "--json" | "--open-settings" | "--audit-settings" | "--open-tray" | "--audit-tray"
            )
        {
            // Known global/desktop flag.
        } else if arg.starts_with('-') {
            // Unknown or subcommand flag -> attach console so error/help is visible.
            return true;
        } else if first_positional.is_none() {
            first_positional = Some(arg);
        }
        i += 1;
    }

    if has_help_or_version {
        return true;
    }

    match first_positional {
        None => false,
        Some("mcp") => has_print_config,
        Some(_) => true,
    }
}

/// Parses process CLI arguments into a [`LaunchMode`] without touching any GUI subsystem.
#[must_use]
pub fn parse_launch_mode(args: &[String]) -> LaunchMode {
    if let Some(worker_mode) = parse_worker_short_circuit(args) {
        return worker_mode;
    }

    match PinexCli::try_parse_from(args) {
        Ok(cli) => {
            if cli.cmd.is_some() {
                LaunchMode::Headless(Box::new(cli))
            } else {
                LaunchMode::Desktop(DesktopLaunchOptions {
                    profile: cli.profile,
                    open_settings: cli.open_settings,
                    open_tray: cli.open_tray,
                    settings_section: cli.section,
                    audit_close_after_secs: cli.audit_close_secs.map(|s| s.clamp(1, 60)),
                })
            }
        }
        Err(err) => LaunchMode::ClapExit(err),
    }
}

fn parse_worker_short_circuit(args: &[String]) -> Option<LaunchMode> {
    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        let kind_opt = if arg == "--worker" {
            args.get(i + 1).map(String::as_str)
        } else {
            arg.strip_prefix("--worker=")
        };
        if let Some(kind) = kind_opt {
            match kind {
                "ocr" => {
                    let idle_ttl_secs = parse_ocr_worker_idle_ttl(&args[i..]);
                    return Some(LaunchMode::OcrWorker { idle_ttl_secs });
                }
                "record" => {
                    return Some(LaunchMode::RecordWorker(args[i..].to_vec()));
                }
                "settings" => {
                    return Some(LaunchMode::SettingsWorker(args[i..].to_vec()));
                }
                "tray" => {
                    return Some(LaunchMode::TrayWorker(args[i..].to_vec()));
                }
                "apply-update" => {
                    return Some(LaunchMode::ApplyUpdateWorker(args[i..].to_vec()));
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn emit_result(json_mode: bool, result: AppResult) -> ExitCode {
    match result {
        Ok(data) => {
            let out: Value = if json_mode {
                json!({ "ok": true, "data": data })
            } else {
                data
            };
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Err(err) => {
            if json_mode {
                println!("{}", err.to_json());
            } else {
                eprintln!("error [{}]: {}\nhint: {}", err.code, err.message, err.hint);
            }
            ExitCode::from(1)
        }
    }
}

/// Executes a parsed headless CLI or MCP command cleanly without initializing Tauri/GUI state.
///
/// Drops the tracing `WorkerGuard` before returning so every queued JSONL audit record is
/// guaranteed to be flushed to `<profile>/logs/app.jsonl.YYYY-MM-DD` prior to exit.
pub fn execute_headless(cli: PinexCli) -> ExitCode {
    #[cfg(feature = "mcp")]
    if matches!(cli.cmd, Some(PinexCmd::Mcp { print_config: true })) {
        let cfg = PinexCore::print_mcp_config(None);
        println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default());
        return ExitCode::SUCCESS;
    }

    let (profile_path, portable_mode, from_env) = match cli.profile.clone() {
        Some(dir) => (dir, false, true),
        None => match resolve_data_dir_info() {
            Ok(res) => (res.path, res.portable_mode, res.from_env),
            Err(err) => {
                return emit_result(
                    cli.json,
                    Err(crate::agent_core::AppError::new(
                        "PROFILE_UNAVAILABLE",
                        err.to_string(),
                        "Specify a writable profile directory via --profile <DIR>.",
                    )),
                );
            }
        },
    };

    let core = match PinexCore::open(&profile_path, portable_mode, from_env) {
        Ok(c) => Arc::new(c),
        Err(err) => return emit_result(cli.json, Err(err)),
    };

    // Initialize daily rolling JSONL file logs + WARN+ stderr (never stdout).
    let log_guard = logging::init_logging(&core.log_dir());

    let code = match cli.cmd {
        Some(PinexCmd::Doctor) => emit_result(cli.json, core.doctor()),
        Some(PinexCmd::Status) => emit_result(cli.json, core.status()),
        Some(PinexCmd::Logs(req)) => emit_result(cli.json, core.tail_logs(&req)),
        Some(PinexCmd::DebugBundle(req)) => {
            emit_result(cli.json, core.create_debug_bundle(&req, Source::Cli))
        }
        Some(PinexCmd::Config(ConfigCmd::Get)) => emit_result(cli.json, core.get_config()),
        Some(PinexCmd::Config(ConfigCmd::Set(req))) => {
            emit_result(cli.json, core.update_config(&req, Source::Cli))
        }
        Some(PinexCmd::History(HistoryCmd::List(req))) => {
            emit_result(cli.json, core.list_history(&req))
        }
        Some(PinexCmd::History(HistoryCmd::Clear(req))) => {
            emit_result(cli.json, core.clear_history(&req, Source::Cli))
        }
        Some(PinexCmd::Ocr(OcrCmd::Status)) => emit_result(cli.json, core.ocr_status()),
        Some(PinexCmd::Ocr(OcrCmd::Recognize(req))) => {
            emit_result(cli.json, core.recognize_image(&req))
        }
        Some(PinexCmd::Pins(PinsCmd::Status)) => emit_result(cli.json, core.list_pins()),
        Some(PinexCmd::Update(UpdateCmd::Status)) => emit_result(cli.json, core.update_status()),
        #[cfg(feature = "mcp")]
        Some(PinexCmd::Mcp {
            print_config: false,
        }) => {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    tracing::error!(error = %err, "failed to create tokio runtime for mcp server");
                    drop(log_guard);
                    return ExitCode::from(1);
                }
            };
            match rt.block_on(crate::mcp::serve(core)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    tracing::error!(error = %err, "mcp server failed");
                    ExitCode::from(1)
                }
            }
        }
        #[cfg(feature = "mcp")]
        Some(PinexCmd::Mcp { print_config: true }) => ExitCode::SUCCESS,
        None => ExitCode::SUCCESS,
    };

    drop(log_guard);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_args(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn short_circuits_ocr_worker_with_custom_and_default_ttl() {
        assert!(matches!(
            parse_launch_mode(&to_args(&["pinex", "--worker", "ocr"])),
            LaunchMode::OcrWorker {
                idle_ttl_secs: pinex_ocr::worker::DEFAULT_IDLE_TTL_SECS
            }
        ));

        assert!(matches!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--worker",
                "ocr",
                "--idle-ttl",
                "3"
            ])),
            LaunchMode::OcrWorker { idle_ttl_secs: 3 }
        ));

        assert!(matches!(
            parse_launch_mode(&to_args(&["pinex", "--worker=ocr", "--idle-ttl=9"])),
            LaunchMode::OcrWorker { idle_ttl_secs: 9 }
        ));
    }

    #[test]
    fn short_circuits_record_worker_preserving_all_flags() {
        let mode = parse_launch_mode(&to_args(&[
            "pinex",
            "--worker",
            "record",
            "--format",
            "gif",
            "--output",
            "/tmp/test.gif",
            "--synthetic-frames",
            "4",
        ]));
        match mode {
            LaunchMode::RecordWorker(forwarded) => {
                let parsed = pinex_record::worker::parse_record_worker_args(&forwarded)
                    .expect("record worker args parse cleanly");
                assert_eq!(parsed.config.format, pinex_record::RecordFormat::Gif);
                assert_eq!(parsed.synthetic_frames, Some(4));
            }
            other => panic!("expected RecordWorker, got {other:?}"),
        }
    }

    #[test]
    fn parses_desktop_audit_settings_flags_and_profile() {
        match parse_launch_mode(&to_args(&["pinex"])) {
            LaunchMode::Desktop(opts) => {
                assert!(!opts.open_settings);
                assert!(!opts.open_tray);
                assert_eq!(opts.settings_section, None);
                assert_eq!(opts.audit_close_after_secs, None);
            }
            other => panic!("expected Desktop, got {other:?}"),
        }

        match parse_launch_mode(&to_args(&[
            "pinex",
            "--profile",
            "/tmp/pinex-iso",
            "--open-settings",
            "--section",
            "memory",
        ])) {
            LaunchMode::Desktop(opts) => {
                assert_eq!(opts.profile, Some(PathBuf::from("/tmp/pinex-iso")));
                assert!(opts.open_settings);
                assert!(opts.should_open_settings_on_boot());
                assert_eq!(opts.settings_section.as_deref(), Some("memory"));
            }
            other => panic!("expected Desktop, got {other:?}"),
        }

        match parse_launch_mode(&to_args(&[
            "pinex",
            "--audit-settings",
            "--section=hotkeys",
            "--audit-close-secs=2",
        ])) {
            LaunchMode::Desktop(opts) => {
                assert!(opts.open_settings);
                assert_eq!(opts.settings_section.as_deref(), Some("hotkeys"));
                assert_eq!(opts.audit_close_after_secs, Some(2));
            }
            other => panic!("expected Desktop, got {other:?}"),
        }

        assert!(matches!(
            parse_launch_mode(&to_args(&["pinex", "--open-tray"])),
            LaunchMode::Desktop(DesktopLaunchOptions {
                open_tray: true,
                ..
            })
        ));

        assert!(matches!(
            parse_launch_mode(&to_args(&["pinex", "--worker", "tray", "--x", "100", "--y", "40"])),
            LaunchMode::TrayWorker(_)
        ));

        assert!(matches!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--worker",
                "apply-update",
                "--plan",
                "C:\\temp\\plan.json"
            ])),
            LaunchMode::ApplyUpdateWorker(_)
        ));
        assert!(matches!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--worker=apply-update",
                "--plan=/tmp/plan.json"
            ])),
            LaunchMode::ApplyUpdateWorker(_)
        ));
    }

    #[test]
    fn windows_console_attachment_skips_gui_workers_and_mcp_stdio() {
        assert!(!should_attach_windows_console(&to_args(&["pinex"])));
        assert!(!should_attach_windows_console(&to_args(&[
            "pinex",
            "--profile",
            "/tmp/demo",
            "--open-settings"
        ])));
        assert!(!should_attach_windows_console(&to_args(&[
            "pinex",
            "--worker",
            "ocr"
        ])));
        assert!(!should_attach_windows_console(&to_args(&[
            "pinex",
            "mcp"
        ])));
        assert!(!should_attach_windows_console(&to_args(&[
            "pinex",
            "--profile",
            "/tmp/demo",
            "mcp"
        ])));

        // Non-MCP CLI subcommands and --print-config attach parent console.
        assert!(should_attach_windows_console(&to_args(&[
            "pinex",
            "--json",
            "doctor"
        ])));
        assert!(should_attach_windows_console(&to_args(&[
            "pinex",
            "--profile",
            "/tmp/demo",
            "status",
            "--json"
        ])));
        assert!(should_attach_windows_console(&to_args(&[
            "pinex",
            "mcp",
            "--print-config"
        ])));
        assert!(should_attach_windows_console(&to_args(&[
            "pinex",
            "--help"
        ])));
    }
}
