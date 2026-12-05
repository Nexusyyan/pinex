//! Pre-GUI CLI argument parser for ephemeral worker short-circuiting and isolated QA launches.

use pinex_ocr::worker::parse_ocr_worker_idle_ttl;

use crate::autostart::is_autostart_isolated;

/// Parsed launch options for the desktop tray host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopLaunchOptions {
    /// Requests opening the ephemeral Settings window immediately after startup.
    /// Honored ONLY when `PINEX_DATA_DIR` is set to keep production boot strictly tray-only.
    pub open_settings: bool,
    /// Requests opening the custom ephemeral Tray Popover immediately after startup.
    /// Honored ONLY when `PINEX_DATA_DIR` is set for isolated visual/memory QA.
    pub open_tray: bool,
    /// Optional initial Settings tab (`general`, `hotkeys`, `memory`, etc.).
    pub settings_section: Option<String>,
    /// Optional auto-close delay in seconds for isolated QA teardown benchmarks
    /// (honored ONLY when isolated under `PINEX_DATA_DIR`).
    pub audit_close_after_secs: Option<u64>,
}

impl DesktopLaunchOptions {
    /// Returns `true` only when both `--open-settings`/`--audit-settings` was passed AND
    /// `PINEX_DATA_DIR` is set (preventing accidental WebView launch in normal desktop sessions).
    #[must_use]
    pub fn should_open_settings_on_boot(&self) -> bool {
        self.open_settings && is_autostart_isolated()
    }

    /// Returns `true` only when `--open-tray`/`--audit-tray` was passed alongside `PINEX_DATA_DIR`.
    #[must_use]
    pub fn should_open_tray_on_boot(&self) -> bool {
        self.open_tray && is_autostart_isolated()
    }
}

/// Top-level execution mode decided BEFORE any Tauri/AppKit/Win32 GUI runtime initializes.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Normal tray-only desktop host runtime.
    Desktop(DesktopLaunchOptions),
}

/// Parses process CLI arguments into a [`LaunchMode`] without touching any GUI subsystem.
#[must_use]
pub fn parse_launch_mode(args: &[String]) -> LaunchMode {
    let mut i = 1usize;
    let mut open_settings = false;
    let mut open_tray = false;
    let mut settings_section: Option<String> = None;
    let mut audit_close_after_secs: Option<u64> = None;

    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--worker" {
            if let Some(kind) = args.get(i + 1).map(String::as_str) {
                match kind {
                    "ocr" => {
                        let idle_ttl_secs = parse_ocr_worker_idle_ttl(&args[i..]);
                        return LaunchMode::OcrWorker { idle_ttl_secs };
                    }
                    "record" => {
                        return LaunchMode::RecordWorker(args[i..].to_vec());
                    }
                    "settings" => {
                        return LaunchMode::SettingsWorker(args[i..].to_vec());
                    }
                    "tray" => {
                        return LaunchMode::TrayWorker(args[i..].to_vec());
                    }
                    "apply-update" => {
                        return LaunchMode::ApplyUpdateWorker(args[i..].to_vec());
                    }
                    _ => {}
                }
            }
        } else if let Some(kind) = arg.strip_prefix("--worker=") {
            match kind {
                "ocr" => {
                    let idle_ttl_secs = parse_ocr_worker_idle_ttl(&args[i..]);
                    return LaunchMode::OcrWorker { idle_ttl_secs };
                }
                "record" => {
                    return LaunchMode::RecordWorker(args[i..].to_vec());
                }
                "settings" => {
                    return LaunchMode::SettingsWorker(args[i..].to_vec());
                }
                "tray" => {
                    return LaunchMode::TrayWorker(args[i..].to_vec());
                }
                "apply-update" => {
                    return LaunchMode::ApplyUpdateWorker(args[i..].to_vec());
                }
                _ => {}
            }
        } else if arg == "--open-settings" || arg == "--audit-settings" {
            open_settings = true;
        } else if arg == "--open-tray" || arg == "--audit-tray" {
            open_tray = true;
        } else if arg == "--section" {
            if let Some(sec) = args.get(i + 1) {
                settings_section = Some(sec.clone());
                i += 1;
            }
        } else if let Some(sec) = arg.strip_prefix("--section=") {
            settings_section = Some(sec.to_string());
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

    LaunchMode::Desktop(DesktopLaunchOptions {
        open_settings,
        open_tray,
        settings_section,
        audit_close_after_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_args(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn short_circuits_ocr_worker_with_custom_and_default_ttl() {
        assert_eq!(
            parse_launch_mode(&to_args(&["pinex", "--worker", "ocr"])),
            LaunchMode::OcrWorker {
                idle_ttl_secs: pinex_ocr::worker::DEFAULT_IDLE_TTL_SECS
            }
        );

        assert_eq!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--worker",
                "ocr",
                "--idle-ttl",
                "3"
            ])),
            LaunchMode::OcrWorker { idle_ttl_secs: 3 }
        );

        assert_eq!(
            parse_launch_mode(&to_args(&["pinex", "--worker=ocr", "--idle-ttl=9"])),
            LaunchMode::OcrWorker { idle_ttl_secs: 9 }
        );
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
    fn parses_desktop_audit_settings_flags() {
        assert_eq!(
            parse_launch_mode(&to_args(&["pinex"])),
            LaunchMode::Desktop(DesktopLaunchOptions {
                open_settings: false,
                open_tray: false,
                settings_section: None,
                audit_close_after_secs: None,
            })
        );

        assert_eq!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--open-settings",
                "--section",
                "memory"
            ])),
            LaunchMode::Desktop(DesktopLaunchOptions {
                open_settings: true,
                open_tray: false,
                settings_section: Some("memory".to_string()),
                audit_close_after_secs: None,
            })
        );

        assert_eq!(
            parse_launch_mode(&to_args(&[
                "pinex",
                "--audit-settings",
                "--section=hotkeys",
                "--audit-close-secs=2"
            ])),
            LaunchMode::Desktop(DesktopLaunchOptions {
                open_settings: true,
                open_tray: false,
                settings_section: Some("hotkeys".to_string()),
                audit_close_after_secs: Some(2),
            })
        );

        assert_eq!(
            parse_launch_mode(&to_args(&["pinex", "--open-tray"])),
            LaunchMode::Desktop(DesktopLaunchOptions {
                open_settings: false,
                open_tray: true,
                settings_section: None,
                audit_close_after_secs: None,
            })
        );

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
}
