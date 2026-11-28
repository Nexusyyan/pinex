//! OS-native Launch-at-Login synchronization for macOS and Windows.
//!
//! Strictly becomes a clean no-op whenever `PRTSC_DATA_DIR` is set (non-empty) so
//! automated tests and visual audits never touch real user login items or registry entries.

#[cfg(any(target_os = "macos", test))]
use std::fs;
#[cfg(any(target_os = "macos", test))]
use std::io::ErrorKind;
use std::path::Path;

/// Environment variable that isolates test and audit runs from mutating real OS login items.
pub const ISOLATION_DATA_DIR_ENV: &str = "PRTSC_DATA_DIR";

/// macOS LaunchAgent label written into `~/Library/LaunchAgents`.
pub const LAUNCH_AGENT_LABEL: &str = "io.github.nexusyyan.prtsc-tools";

/// macOS LaunchAgent plist filename.
pub const LAUNCH_AGENT_FILENAME: &str = "io.github.nexusyyan.prtsc-tools.plist";

/// Windows Current User Run registry subkey.
pub const WINDOWS_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Windows Run registry value name for prtsc-tools.
pub const WINDOWS_RUN_VALUE_NAME: &str = "PrtScTools";

fn is_isolated_env_value(value: Option<&str>) -> bool {
    value.is_some_and(|raw| !raw.trim().is_empty())
}

/// Returns `true` when `PRTSC_DATA_DIR` is set to a non-empty value, disabling host autostart writes.
pub fn is_autostart_isolated() -> bool {
    let value = std::env::var(ISOLATION_DATA_DIR_ENV).ok();
    is_isolated_env_value(value.as_deref())
}

/// Escapes special XML characters for safe embedding inside a plist `<string>` element.
pub fn escape_xml_text(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Renders the macOS LaunchAgent plist XML pointing to `exe_path`.
pub fn render_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped_label = escape_xml_text(LAUNCH_AGENT_LABEL);
    let exe_str = exe_path.to_string_lossy();
    let escaped_exe = escape_xml_text(&exe_str);

    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "    <key>Label</key>\n",
            "    <string>{label}</string>\n",
            "    <key>ProgramArguments</key>\n",
            "    <array>\n",
            "        <string>{exe}</string>\n",
            "    </array>\n",
            "    <key>RunAtLoad</key>\n",
            "    <true/>\n",
            "    <key>KeepAlive</key>\n",
            "    <false/>\n",
            "</dict>\n",
            "</plist>\n"
        ),
        label = escaped_label,
        exe = escaped_exe,
    )
}

/// Formats the quoted executable command stored under `HKCU\...\Run` on Windows.
pub fn format_windows_run_command(exe_path: &Path) -> String {
    let cleaned = exe_path.to_string_lossy().replace('"', "");
    format!("\"{cleaned}\"")
}

#[cfg(any(target_os = "macos", test))]
fn write_launch_agent_plist(plist_path: &Path, exe_path: &Path) -> Result<(), String> {
    if let Some(parent) = plist_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create LaunchAgents directory: {err}"))?;
    }

    let payload = render_macos_launch_agent_plist(exe_path);
    let file_name = plist_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(LAUNCH_AGENT_FILENAME);
    let tmp_path = plist_path.with_file_name(format!("{file_name}.tmp.{}", std::process::id()));

    fs::write(&tmp_path, payload.as_bytes())
        .map_err(|err| format!("failed to write temporary LaunchAgent plist: {err}"))?;
    if let Err(err) = fs::rename(&tmp_path, plist_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to install LaunchAgent plist: {err}"));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn remove_launch_agent_plist(plist_path: &Path) -> Result<(), String> {
    match fs::remove_file(plist_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to remove LaunchAgent plist: {err}")),
    }
}

#[cfg(any(target_os = "macos", test))]
fn sync_macos_launch_agent_at(
    plist_path: &Path,
    exe_path: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        write_launch_agent_plist(plist_path, exe_path)
    } else {
        remove_launch_agent_plist(plist_path)
    }
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_path() -> Result<std::path::PathBuf, String> {
    let home = std::env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .ok_or_else(|| "failed to resolve HOME directory for LaunchAgents".to_string())?;
    Ok(std::path::PathBuf::from(home)
        .join("Library")
        .join("LaunchAgents")
        .join(LAUNCH_AGENT_FILENAME))
}

#[cfg(target_os = "macos")]
fn sync_macos_launch_agent(enabled: bool) -> Result<(), String> {
    let plist_path = macos_launch_agent_path()?;
    if enabled {
        let exe_path = std::env::current_exe()
            .map_err(|err| format!("failed to resolve current executable for autostart: {err}"))?;
        sync_macos_launch_agent_at(&plist_path, &exe_path, true)
    } else {
        remove_launch_agent_plist(&plist_path)
    }
}

#[cfg(target_os = "windows")]
fn encode_wide_nul(input: &str) -> Vec<u16> {
    input.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn sync_windows_run_key(enabled: bool) -> Result<(), String> {
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyW,
        RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was opened by `RegOpenKeyExW` or `RegCreateKeyW` and is closed once.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    let subkey_w = encode_wide_nul(WINDOWS_RUN_SUBKEY);
    let value_name_w = encode_wide_nul(WINDOWS_RUN_VALUE_NAME);

    if enabled {
        let exe_path = std::env::current_exe()
            .map_err(|err| format!("failed to resolve current executable for autostart: {err}"))?;
        let command = format_windows_run_command(&exe_path);
        let command_w = encode_wide_nul(&command);
        let byte_len = u32::try_from(std::mem::size_of_val(command_w.as_slice()))
            .map_err(|_| "autostart executable path exceeds registry value limit".to_string())?;

        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let mut status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            // SAFETY: Creates `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` if absent.
            status = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr(), &mut hkey) };
        }
        if status != ERROR_SUCCESS {
            return Err(format!(
                "failed to open Windows Run registry key (Win32 error {status})"
            ));
        }
        let _guard = RegKeyGuard(hkey);

        // SAFETY: `value_name_w` and `command_w` are valid NUL-terminated UTF-16 buffers,
        // and `byte_len` is the exact byte size of `command_w` including the NUL terminator.
        let write_status = unsafe {
            RegSetValueExW(
                hkey,
                value_name_w.as_ptr(),
                0,
                REG_SZ,
                command_w.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        if write_status != ERROR_SUCCESS {
            return Err(format!(
                "failed to set Windows Run registry value (Win32 error {write_status})"
            ));
        }
        return Ok(());
    }

    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(format!(
            "failed to open Windows Run registry key for removal (Win32 error {status})"
        ));
    }
    let _guard = RegKeyGuard(hkey);

    // SAFETY: `hkey` is a valid open registry handle and `value_name_w` is NUL-terminated UTF-16.
    let delete_status = unsafe { RegDeleteValueW(hkey, value_name_w.as_ptr()) };
    if delete_status == ERROR_SUCCESS || delete_status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!(
            "failed to remove Windows Run registry value (Win32 error {delete_status})"
        ))
    }
}

/// Synchronizes OS Launch-at-Login registration with `enabled`.
///
/// Strictly returns `Ok(())` without side effects whenever `PRTSC_DATA_DIR` is set.
pub fn sync_launch_at_login(enabled: bool) -> Result<(), String> {
    if is_autostart_isolated() {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        sync_macos_launch_agent(enabled)
    }

    #[cfg(target_os = "windows")]
    {
        sync_windows_run_key(enabled)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvVarGuard {
        key: &'static str,
        previous: Option<OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: Serialized by `ENV_LOCK` within `autostart::tests`.
            unsafe {
                std::env::set_var(key, value);
            }
            Self { key, previous }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // SAFETY: Serialized by `ENV_LOCK` within `autostart::tests`.
            unsafe {
                match &self.previous {
                    Some(prev) => std::env::set_var(self.key, prev),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[test]
    fn renders_macos_launch_agent_plist_with_xml_escaping() {
        let exe = PathBuf::from(r#"/Applications/PrtSc & Tools <v1>/MacOS/"prtsc's""#);
        let plist = render_macos_launch_agent_plist(&exe);

        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(
            plist.contains(
                "<key>Label</key>\n    <string>io.github.nexusyyan.prtsc-tools</string>"
            )
        );
        assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>"));
        assert!(plist.contains("<key>KeepAlive</key>\n    <false/>"));
        assert!(plist.contains(
            "<string>/Applications/PrtSc &amp; Tools &lt;v1&gt;/MacOS/&quot;prtsc&apos;s&quot;</string>"
        ));
        assert!(!plist.contains("PrtSc & Tools"));
        assert!(!plist.contains("<v1>"));
    }

    #[test]
    fn atomic_plist_write_overwrite_and_idempotent_remove_in_tempdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plist_path = dir
            .path()
            .join("Library")
            .join("LaunchAgents")
            .join(LAUNCH_AGENT_FILENAME);
        let exe_v1 = PathBuf::from("/Applications/prtsc-tools.app/Contents/MacOS/prtsc-tools");
        let exe_v2 = PathBuf::from("/Users/test/Applications/prtsc-tools.app/Contents/MacOS/prtsc-tools");

        sync_macos_launch_agent_at(&plist_path, &exe_v1, true).expect("install plist");
        assert!(plist_path.exists());
        let content_v1 = fs::read_to_string(&plist_path).expect("read plist v1");
        assert!(content_v1.contains("/Applications/prtsc-tools.app/Contents/MacOS/prtsc-tools"));

        let parent_entries: Vec<_> = fs::read_dir(plist_path.parent().expect("parent"))
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(parent_entries.len(), 1);

        sync_macos_launch_agent_at(&plist_path, &exe_v2, true).expect("update plist");
        let content_v2 = fs::read_to_string(&plist_path).expect("read plist v2");
        assert!(
            content_v2.contains("/Users/test/Applications/prtsc-tools.app/Contents/MacOS/prtsc-tools")
        );
        assert!(!content_v2.contains("\n        <string>/Applications/prtsc-tools.app"));

        sync_macos_launch_agent_at(&plist_path, &exe_v2, false).expect("remove plist");
        assert!(!plist_path.exists());
        sync_macos_launch_agent_at(&plist_path, &exe_v2, false).expect("idempotent remove");
    }

    #[test]
    fn formats_windows_run_command_with_safe_quotes() {
        let normal = Path::new(r"C:\Program Files\prtsc-tools\prtsc-tools.exe");
        assert_eq!(
            format_windows_run_command(normal),
            r#""C:\Program Files\prtsc-tools\prtsc-tools.exe""#
        );

        let embedded_quote = Path::new(r#"C:\Users\demo\prtsc "Beta"\prtsc-tools.exe"#);
        assert_eq!(
            format_windows_run_command(embedded_quote),
            r#""C:\Users\demo\prtsc Beta\prtsc-tools.exe""#
        );
    }

    #[test]
    fn prtsc_data_dir_env_isolates_autostart_sync() {
        assert!(!is_isolated_env_value(None));
        assert!(!is_isolated_env_value(Some("")));
        assert!(!is_isolated_env_value(Some("   ")));
        assert!(is_isolated_env_value(Some("/tmp/prtsc-test-data")));

        let _lock = ENV_LOCK.lock().expect("env lock");
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir_str = dir.path().to_string_lossy().into_owned();
        let _data_guard = EnvVarGuard::set(ISOLATION_DATA_DIR_ENV, &data_dir_str);

        assert!(is_autostart_isolated());
        sync_launch_at_login(true).expect("isolated enable must no-op");
        sync_launch_at_login(false).expect("isolated disable must no-op");
    }
}
