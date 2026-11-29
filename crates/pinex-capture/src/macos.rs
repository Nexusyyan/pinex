//! macOS capture backend using ScreenCaptureKit (`SCScreenshotManager`),
//! CoreGraphics (`CGWindowListCopyWindowInfo` + `CGPreflightScreenCaptureAccess`),
//! and optional Accessibility (`AXUIElement`) sub-element snapping.

#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFNumberType, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID, CGDisplayBounds,
    CGDisplayPixelsHigh, CGDisplayPixelsWide, CGError, CGGetActiveDisplayList, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName,
    kCGWindowOwnerName, kCGWindowOwnerPID,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCWindow,
};
use pinex_core::geometry::{DisplayInfo, RectI32};
use pinex_core::image_buf::RgbaBuffer;
use tracing::{debug, warn};

use crate::{
    CaptureBackend, CaptureError, CaptureSession, DisplayFrame, PermissionStatus, SnapCandidate,
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DISPLAYS: usize = 16;
const AX_MAX_APPS: usize = 3;
const AX_MAX_DEPTH: usize = 2;
const AX_MAX_ELEMENTS_PER_APP: usize = 48;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> *const c_void;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
}

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;

/// RAII wrapper ensuring raw CoreFoundation / AXUIElement pointers are always released.
struct OwnedCfRef(*const c_void);

impl OwnedCfRef {
    fn new(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for OwnedCfRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

/// Non-blocking check for macOS Screen Recording and Accessibility TCC permissions.
/// Never triggers permission dialogs or AppleScript.
pub fn check_permissions() -> PermissionStatus {
    let screen_recording = CGPreflightScreenCaptureAccess();
    let accessibility = unsafe { AXIsProcessTrusted() };
    PermissionStatus {
        screen_recording,
        accessibility,
    }
}

/// Deep-link URL in macOS System Settings for the specified TCC privacy pane.
#[must_use]
pub fn permission_settings_url(kind: crate::PermissionKind) -> &'static str {
    match kind {
        crate::PermissionKind::ScreenRecording => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        crate::PermissionKind::Accessibility => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
    }
}

/// Opens the exact macOS System Settings Privacy pane using `/usr/bin/open`.
pub fn open_permission_settings(kind: crate::PermissionKind) -> Result<(), String> {
    let url = permission_settings_url(kind);
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()
        .map_err(|err| format!("failed to launch System Settings: {err}"))?;
    if !status.success() {
        return Err(format!("open System Settings exited with {status}"));
    }
    Ok(())
}

/// Registers Pinex in the macOS TCC permission list via native OS APIs and opens the matching
/// System Settings pane so the user can toggle access in one click.
pub fn request_permission(kind: crate::PermissionKind) -> Result<PermissionStatus, String> {
    match kind {
        crate::PermissionKind::ScreenRecording => {
            // SAFETY: Calling Apple's public CoreGraphics C API registers this app bundle in
            // System Settings -> Privacy & Security -> Screen & System Audio Recording.
            let _ = unsafe { CGRequestScreenCaptureAccess() };
        }
        crate::PermissionKind::Accessibility => {
            // SAFETY: Passes a valid 1-entry CFDictionary `{ kAXTrustedCheckOptionPrompt: true }`
            // to register this bundle in Accessibility settings, then releases the dictionary.
            unsafe {
                let keys = [kAXTrustedCheckOptionPrompt];
                let values = [kCFBooleanTrue];
                let dict = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    ptr::null(),
                    ptr::null(),
                );
                let _guard = OwnedCfRef::new(dict);
                let _ = AXIsProcessTrustedWithOptions(dict);
            }
        }
    }
    let _ = open_permission_settings(kind);
    Ok(check_permissions())
}

/// Native macOS ScreenCaptureKit + CoreGraphics capture backend.
#[derive(Debug, Default)]
pub struct MacOsCaptureBackend;

/// Transfers ownership of an immutable `SCShareableContent` snapshot from
/// ScreenCaptureKit's completion queue back to the caller thread.
struct SendShareableContent(Retained<SCShareableContent>);

// SAFETY: `SCShareableContent` is an immutable snapshot returned asynchronously
// by ScreenCaptureKit on a private dispatch queue and consumed exclusively by
// the single receiving thread once sent over the channel.
unsafe impl Send for SendShareableContent {}

impl MacOsCaptureBackend {
    pub fn new() -> Self {
        Self
    }

    fn fetch_shareable_content() -> Result<Retained<SCShareableContent>, CaptureError> {
        let (tx, rx) = mpsc::channel::<Result<SendShareableContent, String>>();
        let tx_cell = Arc::new(Mutex::new(Some(tx)));
        let tx_clone = Arc::clone(&tx_cell);

        let block = RcBlock::new(
            move |content: *mut SCShareableContent, err: *mut NSError| {
                autoreleasepool(|_| {
                    let result = if !err.is_null() {
                        let ns_err = unsafe { &*err };
                        Err(ns_err.localizedDescription().to_string())
                    } else if content.is_null() {
                        Err("SCShareableContent returned null without error".to_string())
                    } else {
                        match unsafe { Retained::retain(content) } {
                            Some(retained) => Ok(SendShareableContent(retained)),
                            None => Err("failed to retain SCShareableContent".to_string()),
                        }
                    };
                    if let Ok(mut guard) = tx_clone.lock()
                        && let Some(sender) = guard.take()
                    {
                        let _ = sender.send(result);
                    }
                });
            },
        );

        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false,
                true,
                &block,
            );
        }

        match rx.recv_timeout(CAPTURE_TIMEOUT) {
            Ok(Ok(content)) => Ok(content.0),
            Ok(Err(msg)) => Err(CaptureError::CaptureFailed(format!(
                "SCShareableContent failed: {msg}"
            ))),
            Err(_) => Err(CaptureError::Timeout(
                "timed out waiting for SCShareableContent".to_string(),
            )),
        }
    }

    fn capture_sc_display(
        display: &SCDisplay,
        excluded_windows: &NSArray<SCWindow>,
    ) -> Result<DisplayFrame, CaptureError> {
        let display_id = unsafe { display.displayID() };
        let logical_bounds = CGDisplayBounds(display_id);
        let pixel_w = CGDisplayPixelsWide(display_id).max(1);
        let pixel_h = CGDisplayPixelsHigh(display_id).max(1);
        let logical_w = (logical_bounds.size.width.round() as i32).max(1);
        let logical_h = (logical_bounds.size.height.round() as i32).max(1);
        let scale_factor = ((pixel_w as f64) / f64::from(logical_w)).max(1.0);
        let is_primary = display_id == CGMainDisplayID();

        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                objc2::AnyThread::alloc(),
                display,
                excluded_windows,
            )
        };
        let config = unsafe { SCStreamConfiguration::new() };
        unsafe {
            config.setWidth(pixel_w);
            config.setHeight(pixel_h);
            config.setShowsCursor(false);
            config.setScalesToFit(false);
        }

        let (tx, rx) = mpsc::channel::<Result<RgbaBuffer, String>>();
        let tx_cell = Arc::new(Mutex::new(Some(tx)));
        let tx_clone = Arc::clone(&tx_cell);

        let block = RcBlock::new(move |cg_image: *mut CGImage, err: *mut NSError| {
            autoreleasepool(|_| {
                let result = if !err.is_null() {
                    let ns_err = unsafe { &*err };
                    Err(ns_err.localizedDescription().to_string())
                } else if cg_image.is_null() {
                    Err("SCScreenshotManager returned null CGImage".to_string())
                } else {
                    let img_ref = unsafe { &*cg_image };
                    cg_image_to_rgba(img_ref)
                };
                if let Ok(mut guard) = tx_clone.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(result);
                }
            });
        });

        unsafe {
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &filter,
                &config,
                Some(&block),
            );
        }

        let buffer = match rx.recv_timeout(CAPTURE_TIMEOUT) {
            Ok(Ok(buf)) => buf,
            Ok(Err(msg)) => {
                return Err(CaptureError::CaptureFailed(format!(
                    "SCScreenshotManager capture failed on display {display_id}: {msg}"
                )));
            }
            Err(_) => {
                return Err(CaptureError::Timeout(format!(
                    "timed out capturing display {display_id}"
                )));
            }
        };

        let display_info = DisplayInfo {
            id: display_id,
            name: if is_primary {
                "Primary Display".to_string()
            } else {
                format!("Display {display_id}")
            },
            bounds: RectI32::new(
                logical_bounds.origin.x.round() as i32,
                logical_bounds.origin.y.round() as i32,
                logical_w,
                logical_h,
            ),
            scale_factor,
            is_primary,
        };

        Ok(DisplayFrame {
            display: display_info,
            buffer,
        })
    }
}

/// Converts a `CGImage` into a straight-alpha `RgbaBuffer` using `CGBitmapContextCreate`.
pub fn cg_image_to_rgba(image: &CGImage) -> Result<RgbaBuffer, String> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    if width == 0 || height == 0 {
        return Err("CGImage has zero dimensions".to_string());
    }
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| "CGImage stride overflow".to_string())?;
    let total_bytes = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| "CGImage buffer overflow".to_string())?;

    let mut pixels = vec![0_u8; total_bytes];
    let color_space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| "CGColorSpaceCreateDeviceRGB returned null".to_string())?;

    // RGBA8888 premultiplied-last in big-endian byte order maps directly to [R, G, B, A].
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    let ctx = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| "CGBitmapContextCreate failed".to_string())?;

    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    CGContext::draw_image(Some(&ctx), rect, Some(image));
    drop(ctx);
    drop(color_space);

    // Un-premultiply any semi-transparent pixels cleanly (fast no-op for opaque pixels).
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a > 0 && a < 255 {
            let a16 = u16::from(a);
            px[0] = ((u16::from(px[0]) * 255 + (a16 / 2)) / a16).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + (a16 / 2)) / a16).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + (a16 / 2)) / a16).min(255) as u8;
        }
    }

    RgbaBuffer::from_raw(width as u32, height as u32, pixels).map_err(|e| e.to_string())
}

impl CaptureBackend for MacOsCaptureBackend {
    fn backend_name(&self) -> &'static str {
        "macos-screencapturekit"
    }

    fn check_permissions(&self) -> PermissionStatus {
        check_permissions()
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        let mut ids = [0 as CGDirectDisplayID; MAX_DISPLAYS];
        let mut count: u32 = 0;
        let err = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
        if err != CGError::Success || count == 0 {
            return Err(CaptureError::NoDisplays);
        }
        let main_id = CGMainDisplayID();
        let mut out = Vec::with_capacity(count as usize);
        for &id in &ids[..count as usize] {
            let bounds = CGDisplayBounds(id);
            let logical_w = (bounds.size.width.round() as i32).max(1);
            let logical_h = (bounds.size.height.round() as i32).max(1);
            let pixel_w = CGDisplayPixelsWide(id).max(1);
            let scale = ((pixel_w as f64) / f64::from(logical_w)).max(1.0);
            let is_primary = id == main_id;
            out.push(DisplayInfo {
                id,
                name: if is_primary {
                    "Primary Display".to_string()
                } else {
                    format!("Display {id}")
                },
                bounds: RectI32::new(
                    bounds.origin.x.round() as i32,
                    bounds.origin.y.round() as i32,
                    logical_w,
                    logical_h,
                ),
                scale_factor: scale,
                is_primary,
            });
        }
        Ok(out)
    }

    fn list_snap_candidates(
        &self,
        exclude_pid: Option<u32>,
        include_elements: bool,
    ) -> Result<Vec<SnapCandidate>, CaptureError> {
        autoreleasepool(|_| {
            let own_pid = exclude_pid.unwrap_or_else(std::process::id) as i32;
            let options =
                CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
            let Some(array) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
                return Ok(Vec::new());
            };

            let count = array.count();
            let mut candidates = Vec::new();
            let mut front_pids: Vec<(i32, String, i32)> = Vec::new();
            let mut seen_pids: HashSet<i32> = HashSet::new();
            let mut z_order: i32 = 0;

            for i in 0..count {
                let raw_dict = unsafe { array.value_at_index(i) };
                if raw_dict.is_null() {
                    continue;
                }
                let dict = unsafe { &*(raw_dict.cast::<CFDictionary>()) };

                let owner_pid = dict_get_i32(dict, unsafe { kCGWindowOwnerPID }).unwrap_or(0);
                if owner_pid <= 0 || owner_pid == own_pid {
                    continue;
                }

                // Restrict window snapping to standard desktop layer windows.
                let layer = dict_get_i32(dict, unsafe { kCGWindowLayer }).unwrap_or(0);
                if layer != 0 {
                    continue;
                }

                let alpha = dict_get_f64(dict, unsafe { kCGWindowAlpha }).unwrap_or(1.0);
                if alpha <= 0.01 {
                    continue;
                }

                let Some(bounds) = dict_get_cg_rect(dict, unsafe { kCGWindowBounds }) else {
                    continue;
                };
                if bounds.width < 24 || bounds.height < 24 {
                    continue;
                }

                let app_name =
                    dict_get_string(dict, unsafe { kCGWindowOwnerName }).unwrap_or_default();
                let title = dict_get_string(dict, unsafe { kCGWindowName }).unwrap_or_default();

                if seen_pids.insert(owner_pid) && front_pids.len() < AX_MAX_APPS {
                    front_pids.push((owner_pid, app_name.clone(), z_order));
                }

                candidates.push(SnapCandidate {
                    bounds,
                    title,
                    app_name,
                    z_order,
                    is_element: false,
                });
                z_order += 1;
            }

            // Optional Accessibility sub-element snapping ONLY when AX is already granted.
            if include_elements && unsafe { AXIsProcessTrusted() } {
                for (pid, app_name, app_z) in front_pids {
                    collect_ax_elements_for_app(pid, &app_name, app_z, &mut candidates);
                }
            }

            debug!(count = candidates.len(), "enumerated macOS snap candidates");
            Ok(candidates)
        })
    }

    fn capture_all_displays(
        &self,
        exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(CaptureError::PermissionDenied {
                permission: "screen_recording",
                guidance: "Enable Screen Recording for pinex in System Settings -> Privacy & Security -> Screen & System Audio Recording.",
            });
        }

        autoreleasepool(|_| {
            let content = Self::fetch_shareable_content()?;
            let displays = unsafe { content.displays() };
            if displays.is_empty() {
                return Err(CaptureError::NoDisplays);
            }

            let excluded = build_excluded_windows(&content, exclude_window_ids);
            let mut frames = Vec::with_capacity(displays.len());
            for display in displays.iter() {
                frames.push(Self::capture_sc_display(&display, &excluded)?);
            }

            let candidates = self
                .list_snap_candidates(None, include_elements)
                .unwrap_or_else(|err| {
                    warn!(error = %err, "failed to enumerate snap candidates; continuing");
                    Vec::new()
                });

            Ok(CaptureSession::new(frames, candidates))
        })
    }

    fn capture_display(
        &self,
        display_id: u32,
        exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(CaptureError::PermissionDenied {
                permission: "screen_recording",
                guidance: "Enable Screen Recording for pinex in System Settings -> Privacy & Security -> Screen & System Audio Recording.",
            });
        }

        autoreleasepool(|_| {
            let content = Self::fetch_shareable_content()?;
            let displays = unsafe { content.displays() };
            let target = displays
                .iter()
                .find(|d| unsafe { d.displayID() } == display_id)
                .ok_or(CaptureError::DisplayNotFound(display_id))?;

            let excluded = build_excluded_windows(&content, exclude_window_ids);
            let frame = Self::capture_sc_display(&target, &excluded)?;
            let candidates = self
                .list_snap_candidates(None, include_elements)
                .unwrap_or_default();

            Ok(CaptureSession::new(vec![frame], candidates))
        })
    }
}

fn build_excluded_windows(
    content: &SCShareableContent,
    exclude_window_ids: &[u32],
) -> Retained<NSArray<SCWindow>> {
    let own_pid = std::process::id() as libc::pid_t;
    let id_set: HashSet<u32> = exclude_window_ids.iter().copied().collect();
    let all_windows = unsafe { content.windows() };
    let mut excluded: Vec<Retained<SCWindow>> = Vec::new();

    for win in all_windows.iter() {
        let wid = unsafe { win.windowID() };
        let is_own_app = unsafe { win.owningApplication() }
            .map(|app| unsafe { app.processID() } == own_pid)
            .unwrap_or(false);
        if is_own_app || id_set.contains(&wid) {
            excluded.push(win);
        }
    }

    NSArray::from_retained_slice(&excluded)
}

fn cf_str_key(key: &'static CFString) -> *const c_void {
    (key as *const CFString).cast::<c_void>()
}

fn dict_get_i32(dict: &CFDictionary, key: &'static CFString) -> Option<i32> {
    let ptr = unsafe { dict.value(cf_str_key(key)) };
    if ptr.is_null() {
        return None;
    }
    let num = unsafe { &*(ptr.cast::<CFNumber>()) };
    let mut out: i32 = 0;
    let ok = unsafe { num.value(CFNumberType::SInt32Type, (&mut out as *mut i32).cast::<c_void>()) };
    ok.then_some(out)
}

fn dict_get_f64(dict: &CFDictionary, key: &'static CFString) -> Option<f64> {
    let ptr = unsafe { dict.value(cf_str_key(key)) };
    if ptr.is_null() {
        return None;
    }
    let num = unsafe { &*(ptr.cast::<CFNumber>()) };
    let mut out: f64 = 0.0;
    let ok =
        unsafe { num.value(CFNumberType::Float64Type, (&mut out as *mut f64).cast::<c_void>()) };
    ok.then_some(out)
}

fn dict_get_string(dict: &CFDictionary, key: &'static CFString) -> Option<String> {
    let ptr = unsafe { dict.value(cf_str_key(key)) };
    if ptr.is_null() {
        return None;
    }
    if unsafe { CFGetTypeID(ptr) } != unsafe { CFStringGetTypeID() } {
        return None;
    }
    let s = unsafe { &*(ptr.cast::<CFString>()) };
    Some(s.to_string())
}

fn dict_get_cg_rect(dict: &CFDictionary, key: &'static CFString) -> Option<RectI32> {
    let ptr = unsafe { dict.value(cf_str_key(key)) };
    if ptr.is_null() {
        return None;
    }
    let bounds_dict = unsafe { &*(ptr.cast::<CFDictionary>()) };
    let mut rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds_dict), &mut rect) };
    if !ok {
        return None;
    }
    Some(RectI32::new(
        rect.origin.x.round() as i32,
        rect.origin.y.round() as i32,
        rect.size.width.round() as i32,
        rect.size.height.round() as i32,
    ))
}

fn collect_ax_elements_for_app(
    pid: i32,
    app_name: &str,
    z_order: i32,
    out: &mut Vec<SnapCandidate>,
) {
    let Some(app_elem) = OwnedCfRef::new(unsafe { AXUIElementCreateApplication(pid) }) else {
        return;
    };
    let attr_windows = CFString::from_static_str("AXWindows");
    let Some(windows_val) = ax_copy_attr(app_elem.as_ptr(), &attr_windows) else {
        return;
    };
    if unsafe { CFGetTypeID(windows_val.as_ptr()) } != unsafe { CFArrayGetTypeID() } {
        return;
    }

    let arr = unsafe { &*(windows_val.as_ptr().cast::<CFArray>()) };
    let mut collected = 0usize;
    for i in 0..arr.count().min(3) {
        let win_ptr = unsafe { arr.value_at_index(i) };
        if win_ptr.is_null() {
            continue;
        }
        walk_ax_children(
            win_ptr,
            app_name,
            z_order,
            0,
            &mut collected,
            out,
        );
    }
}

fn walk_ax_children(
    element: *const c_void,
    app_name: &str,
    z_order: i32,
    depth: usize,
    collected: &mut usize,
    out: &mut Vec<SnapCandidate>,
) {
    if depth > AX_MAX_DEPTH || *collected >= AX_MAX_ELEMENTS_PER_APP {
        return;
    }

    if depth > 0
        && let Some(bounds) = ax_element_bounds(element)
        && bounds.width >= 20
        && bounds.height >= 20
        && bounds.width <= 4096
        && bounds.height <= 4096
    {
        let title = ax_element_title(element).unwrap_or_default();
        out.push(SnapCandidate {
            bounds,
            title,
            app_name: app_name.to_string(),
            z_order,
            is_element: true,
        });
        *collected += 1;
    }

    if depth == AX_MAX_DEPTH {
        return;
    }

    let attr_children = CFString::from_static_str("AXChildren");
    let Some(children_val) = ax_copy_attr(element, &attr_children) else {
        return;
    };
    if unsafe { CFGetTypeID(children_val.as_ptr()) } != unsafe { CFArrayGetTypeID() } {
        return;
    }
    let arr = unsafe { &*(children_val.as_ptr().cast::<CFArray>()) };
    for i in 0..arr.count().min(24) {
        if *collected >= AX_MAX_ELEMENTS_PER_APP {
            break;
        }
        let child = unsafe { arr.value_at_index(i) };
        if !child.is_null() {
            walk_ax_children(child, app_name, z_order, depth + 1, collected, out);
        }
    }
}

fn ax_copy_attr(element: *const c_void, attr: &CFRetained<CFString>) -> Option<OwnedCfRef> {
    let mut out_ptr: *const c_void = ptr::null();
    let attr_ptr = NonNull::from(&**attr).as_ptr().cast::<c_void>();
    let status = unsafe { AXUIElementCopyAttributeValue(element, attr_ptr, &mut out_ptr) };
    if status == K_AX_ERROR_SUCCESS {
        OwnedCfRef::new(out_ptr)
    } else {
        None
    }
}

fn ax_element_bounds(element: *const c_void) -> Option<RectI32> {
    let attr_pos = CFString::from_static_str("AXPosition");
    let attr_size = CFString::from_static_str("AXSize");
    let pos_val = ax_copy_attr(element, &attr_pos)?;
    let size_val = ax_copy_attr(element, &attr_size)?;

    let mut pos = CGPoint::new(0.0, 0.0);
    let mut size = CGSize::new(0.0, 0.0);
    let pos_ok = unsafe {
        AXValueGetValue(
            pos_val.as_ptr(),
            K_AX_VALUE_TYPE_CGPOINT,
            (&mut pos as *mut CGPoint).cast::<c_void>(),
        )
    };
    let size_ok = unsafe {
        AXValueGetValue(
            size_val.as_ptr(),
            K_AX_VALUE_TYPE_CGSIZE,
            (&mut size as *mut CGSize).cast::<c_void>(),
        )
    };
    if !pos_ok || !size_ok {
        return None;
    }
    Some(RectI32::new(
        pos.x.round() as i32,
        pos.y.round() as i32,
        size.width.round() as i32,
        size.height.round() as i32,
    ))
}

fn ax_element_title(element: *const c_void) -> Option<String> {
    let attr_title = CFString::from_static_str("AXTitle");
    if let Some(val) = ax_copy_attr(element, &attr_title)
        && unsafe { CFGetTypeID(val.as_ptr()) } == unsafe { CFStringGetTypeID() }
    {
        let s = unsafe { &*(val.as_ptr().cast::<CFString>()) }.to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    let attr_role = CFString::from_static_str("AXRole");
    let val = ax_copy_attr(element, &attr_role)?;
    if unsafe { CFGetTypeID(val.as_ptr()) } == unsafe { CFStringGetTypeID() } {
        return Some(unsafe { &*(val.as_ptr().cast::<CFString>()) }.to_string());
    }
    None
}
