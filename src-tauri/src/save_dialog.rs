//! Native OS file save dialog abstraction for one-off "Save As" exports.
//!
//! Uses Win32 `GetSaveFileNameW` on Windows and `NSSavePanel` (via JXA/AppKit) on macOS so users
//! can pick a one-off directory, filename, and image format (PNG / JPEG / WebP) without mutating
//! their default Quick Save settings.

use std::path::{Path, PathBuf};

use pinex_core::config::ImageFormat;
use serde::{Deserialize, Serialize};

/// Raw selection returned by a Save-As dialog before extension/encoder reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAsSelection {
    pub path: PathBuf,
    pub filter_format: Option<ImageFormat>,
}

/// Structured receipt returned to callers / IPC after a confirmed Save-As export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveAsResult {
    pub path: String,
    pub format: ImageFormat,
    pub bytes_written: usize,
}

/// Pluggable Save-As file dialog interface enabling deterministic unit/acceptance testing.
pub trait SaveAsDialog {
    /// Displays a Save-As dialog seeded with `initial_dir`, `suggested_filename`, and
    /// `default_format`. Returns `Ok(None)` when the user cancels.
    fn prompt_save_as(
        &self,
        initial_dir: Option<&Path>,
        suggested_filename: &str,
        default_format: ImageFormat,
    ) -> Result<Option<SaveAsSelection>, String>;
}

/// Production native OS Save-As dialog.
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeSaveAsDialog;

impl SaveAsDialog for NativeSaveAsDialog {
    fn prompt_save_as(
        &self,
        initial_dir: Option<&Path>,
        suggested_filename: &str,
        default_format: ImageFormat,
    ) -> Result<Option<SaveAsSelection>, String> {
        prompt_native_save_as(initial_dir, suggested_filename, default_format)
    }
}

#[cfg(target_os = "windows")]
fn prompt_native_save_as(
    initial_dir: Option<&Path>,
    suggested_filename: &str,
    default_format: ImageFormat,
) -> Result<Option<SaveAsSelection>, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetSaveFileNameW, OFN_EXPLORER, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    fn to_wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    // Double-NUL terminated Win32 filter pairs (indices are 1-based).
    let filter_raw = concat!(
        "PNG Image (*.png)\0*.png\0",
        "JPEG Image (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0",
        "WebP Image (*.webp)\0*.webp\0",
        "\0"
    );
    let filter_wide: Vec<u16> = filter_raw.encode_utf16().collect();
    let title_wide: Vec<u16> = "Save Capture As\0".encode_utf16().collect();
    let def_ext_wide: Vec<u16> = format!("{}\0", default_format.extension())
        .encode_utf16()
        .collect();

    let initial_dir_wide = initial_dir
        .filter(|dir| dir.is_dir())
        .map(|dir| to_wide_nul(dir.as_os_str()));

    let mut file_buf: Vec<u16> = vec![0u16; 4096];
    let suggested_wide: Vec<u16> = suggested_filename.encode_utf16().collect();
    let copy_len = suggested_wide.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&suggested_wide[..copy_len]);

    let initial_filter_index = match default_format {
        ImageFormat::Png => 1,
        ImageFormat::Jpeg => 2,
        ImageFormat::Webp => 3,
    };

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter_wide.as_ptr();
    ofn.nFilterIndex = initial_filter_index;
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrInitialDir = initial_dir_wide
        .as_ref()
        .map_or(std::ptr::null(), Vec::as_ptr);
    ofn.lpstrTitle = title_wide.as_ptr();
    ofn.lpstrDefExt = def_ext_wide.as_ptr();
    ofn.Flags = OFN_EXPLORER
        | OFN_HIDEREADONLY
        | OFN_NOCHANGEDIR
        | OFN_OVERWRITEPROMPT
        | OFN_PATHMUSTEXIST;

    let accepted = unsafe { GetSaveFileNameW(&mut ofn) };
    if accepted == 0 {
        let err_code = unsafe { CommDlgExtendedError() };
        if err_code == 0 {
            return Ok(None);
        }
        return Err(format!(
            "native Windows Save As dialog failed (CommDlgExtendedError=0x{err_code:08x})"
        ));
    }

    let nul_pos = file_buf
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or(file_buf.len());
    let path = PathBuf::from(std::ffi::OsString::from_wide(&file_buf[..nul_pos]));
    let filter_format = match ofn.nFilterIndex {
        1 => Some(ImageFormat::Png),
        2 => Some(ImageFormat::Jpeg),
        3 => Some(ImageFormat::Webp),
        _ => None,
    };

    Ok(Some(SaveAsSelection {
        path,
        filter_format,
    }))
}

#[cfg(target_os = "macos")]
fn prompt_native_save_as(
    initial_dir: Option<&Path>,
    suggested_filename: &str,
    default_format: ImageFormat,
) -> Result<Option<SaveAsSelection>, String> {
    use std::process::Command;

    const JXA_SCRIPT: &str = r#"
ObjC.import('AppKit');
ObjC.import('Foundation');

function run() {
  var env = $.NSProcessInfo.processInfo.environment;
  var initDir = env.objectForKey('PINEX_SAVE_DIR');
  var initName = env.objectForKey('PINEX_SAVE_NAME');
  var initFmt = env.objectForKey('PINEX_SAVE_FMT');
  var fmtStr = initFmt ? ObjC.unwrap(initFmt) : 'png';

  $.NSApplication.sharedApplication.activateIgnoringOtherApps(true);
  var panel = $.NSSavePanel.savePanel;
  panel.canCreateDirectories = true;
  panel.title = $('Save Capture As');
  if (initDir && ObjC.unwrap(initDir).length > 0) {
    panel.directoryURL = $.NSURL.fileURLWithPathIsDirectory(initDir, true);
  }
  if (initName && ObjC.unwrap(initName).length > 0) {
    panel.nameFieldStringValue = initName;
  }

  var accessory = $.NSView.alloc.initWithFrame($.NSMakeRect(0, 0, 260, 32));
  var label = $.NSTextField.labelWithString($('Format:'));
  label.frame = $.NSMakeRect(0, 6, 56, 20);
  accessory.addSubview(label);

  var popup = $.NSPopUpButton.alloc.initWithFramePullsDown($.NSMakeRect(60, 3, 190, 26), false);
  popup.addItemWithTitle($('PNG (.png)'));
  popup.addItemWithTitle($('JPEG (.jpg)'));
  popup.addItemWithTitle($('WebP (.webp)'));
  var idx = fmtStr === 'jpeg' ? 1 : (fmtStr === 'webp' ? 2 : 0);
  popup.selectItemAtIndex(idx);
  accessory.addSubview(popup);
  panel.accessoryView = accessory;

  var response = panel.runModal;
  if (response !== $.NSModalResponseOK) {
    return '';
  }
  var url = panel.URL;
  if (!url) {
    return '';
  }
  var chosenIdx = popup.indexOfSelectedItem;
  var chosenFmt = chosenIdx === 1 ? 'jpeg' : (chosenIdx === 2 ? 'webp' : 'png');
  return JSON.stringify({
    path: ObjC.unwrap(url.path),
    format: chosenFmt
  });
}
"#;

    let fmt_str = match default_format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Webp => "webp",
    };

    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.arg("-l").arg("JavaScript").arg("-e").arg(JXA_SCRIPT);
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        cmd.env("PINEX_SAVE_DIR", dir);
    }
    cmd.env("PINEX_SAVE_NAME", suggested_filename);
    cmd.env("PINEX_SAVE_FMT", fmt_str);

    let output = cmd
        .output()
        .map_err(|err| format!("failed to launch native macOS Save As panel: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "native macOS Save As panel failed: {}",
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() {
        return Ok(None);
    }

    #[derive(Deserialize)]
    struct JxaSaveOutput {
        path: String,
        format: String,
    }

    let parsed: JxaSaveOutput = serde_json::from_str(&stdout)
        .map_err(|err| format!("invalid Save As dialog output: {err}"))?;
    let filter_format = match parsed.format.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpeg" | "jpg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    };

    Ok(Some(SaveAsSelection {
        path: PathBuf::from(parsed.path),
        filter_format,
    }))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn prompt_native_save_as(
    _initial_dir: Option<&Path>,
    _suggested_filename: &str,
    _default_format: ImageFormat,
) -> Result<Option<SaveAsSelection>, String> {
    Err("native Save As dialog is not supported on this platform".to_string())
}
