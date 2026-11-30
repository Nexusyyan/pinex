//! macOS capture backend using ScreenCaptureKit (`SCScreenshotManager`),
//! CoreGraphics (`CGWindowListCopyWindowInfo` + `CGPreflightScreenCaptureAccess`),
//! and optional Accessibility (`AXUIElement`) sub-element snapping.

#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::{
    CFDictionary, CFNumber, CFNumberType, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID, CGDisplayBounds,
    CGDisplayCopyDisplayMode, CGDisplayMode, CGDisplayPixelsHigh, CGDisplayPixelsWide, CGError,
    CGGetActiveDisplayList, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGInterpolationQuality, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGColorSpaceSRGB, kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen,
    kCGWindowLayer, kCGWindowName, kCGWindowOwnerName, kCGWindowOwnerPID,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCRunningApplication, SCScreenshotManager,
    SCShareableContent, SCStreamConfiguration, SCWindow,
};
use pinex_core::geometry::{DisplayInfo, PointI32, RectI32, clamp_rect};
use pinex_core::image_buf::RgbaBuffer;
use tracing::{debug, warn};

use crate::{
    CaptureBackend, CaptureError, CaptureSession, DisplayFrame, PermissionStatus, SnapCandidate,
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DISPLAYS: usize = 16;
const AX_MAX_PARENT_HOPS: usize = 12;
const AX_HIT_TEST_TIMEOUT_SECS: f32 = 0.03;

static AX_MANUAL_ENABLED_PIDS: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCopyElementAtPosition(
        application: *const c_void,
        x: f32,
        y: f32,
        element: *mut *const c_void,
    ) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *const c_void,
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
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFStringGetTypeID() -> usize;
}

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;
const K_AX_VALUE_TYPE_CGRECT: u32 = 4;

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
        excluded_apps: &NSArray<SCRunningApplication>,
        excluded_windows: &NSArray<SCWindow>,
        has_external_window_excludes: bool,
    ) -> Result<DisplayFrame, CaptureError> {
        let display_id = unsafe { display.displayID() };
        let logical_bounds = CGDisplayBounds(display_id);
        let logical_w = (logical_bounds.size.width.round() as i32).max(1);
        let logical_h = (logical_bounds.size.height.round() as i32).max(1);
        let is_primary = display_id == CGMainDisplayID();

        let filter = unsafe {
            if !excluded_apps.is_empty() && !has_external_window_excludes {
                let empty_except: Retained<NSArray<SCWindow>> = NSArray::new();
                SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                    objc2::AnyThread::alloc(),
                    display,
                    excluded_apps,
                    &empty_except,
                )
            } else {
                SCContentFilter::initWithDisplay_excludingWindows(
                    objc2::AnyThread::alloc(),
                    display,
                    excluded_windows,
                )
            }
        };
        let filter_scale = f64::from(unsafe { filter.pointPixelScale() });
        let (pixel_w, pixel_h) =
            display_backing_pixels(display_id, logical_w, logical_h, Some(filter_scale));

        let config = unsafe { SCStreamConfiguration::new() };
        unsafe {
            config.setWidth(pixel_w);
            config.setHeight(pixel_h);
            config.setCaptureResolution(SCCaptureResolutionType::Best);
            config.setShowsCursor(false);
            config.setScalesToFit(false);
            config.setPreservesAspectRatio(true);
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

        let scale_factor = (f64::from(buffer.width()) / f64::from(logical_w)).max(1.0);
        debug!(
            display_id,
            logical_w,
            logical_h,
            requested_w = pixel_w,
            requested_h = pixel_h,
            actual_w = buffer.width(),
            actual_h = buffer.height(),
            scale_factor,
            "captured macOS HiDPI display frame"
        );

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

/// Resolves the physical backing pixel dimensions for a display given its logical
/// point bounds, optional `CGDisplayMode` `(width, height, pixel_width, pixel_height)`,
/// and optional `SCContentFilter::pointPixelScale`.
fn resolve_backing_dimensions(
    logical_w: i32,
    logical_h: i32,
    mode_dims: Option<(usize, usize, usize, usize)>,
    filter_scale: Option<f64>,
) -> (usize, usize) {
    let lw = logical_w.max(1) as usize;
    let lh = logical_h.max(1) as usize;

    let (mut pw, mut ph) = if let Some((mw, mh, mpw, mph)) = mode_dims
        && mw > 0
        && mh > 0
        && mpw > 0
        && mph > 0
    {
        if mw == lw && mh == lh {
            (mpw, mph)
        } else if mw == lh && mh == lw {
            // 90/270-degree rotated display: swap backing pixel axes.
            (mph, mpw)
        } else {
            let sx = ((mpw as f64) / (mw as f64)).max(1.0);
            let sy = ((mph as f64) / (mh as f64)).max(1.0);
            (
                ((lw as f64) * sx).round().max(1.0) as usize,
                ((lh as f64) * sy).round().max(1.0) as usize,
            )
        }
    } else {
        (lw, lh)
    };

    if let Some(scale) = filter_scale
        && scale.is_finite()
        && scale > 1.0
    {
        let scaled_w = ((lw as f64) * scale).round().max(1.0) as usize;
        let scaled_h = ((lh as f64) * scale).round().max(1.0) as usize;
        pw = pw.max(scaled_w);
        ph = ph.max(scaled_h);
    }

    (pw.max(1), ph.max(1))
}

/// Queries the true Retina backing pixel dimensions of `display_id` via `CGDisplayCopyDisplayMode`
/// (unlike `CGDisplayPixelsWide/High`, which return logical points on HiDPI macOS displays).
fn display_backing_pixels(
    display_id: CGDirectDisplayID,
    logical_w: i32,
    logical_h: i32,
    filter_scale: Option<f64>,
) -> (usize, usize) {
    let mode_dims = CGDisplayCopyDisplayMode(display_id).map(|mode| {
        (
            CGDisplayMode::width(Some(&mode)),
            CGDisplayMode::height(Some(&mode)),
            CGDisplayMode::pixel_width(Some(&mode)),
            CGDisplayMode::pixel_height(Some(&mode)),
        )
    });
    if mode_dims.is_some() {
        resolve_backing_dimensions(logical_w, logical_h, mode_dims, filter_scale)
    } else {
        let fallback_w = CGDisplayPixelsWide(display_id).max(1);
        let fallback_h = CGDisplayPixelsHigh(display_id).max(1);
        resolve_backing_dimensions(
            logical_w,
            logical_h,
            Some((logical_w.max(1) as usize, logical_h.max(1) as usize, fallback_w, fallback_h)),
            filter_scale,
        )
    }
}

/// Converts a `CGImage` into a straight-alpha sRGB `RgbaBuffer` using `CGBitmapContextCreate`.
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
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .or_else(CGColorSpace::new_device_rgb)
        .ok_or_else(|| "failed to create sRGB CGColorSpace".to_string())?;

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
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::None);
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
            let (pixel_w, _) = display_backing_pixels(id, logical_w, logical_h, None);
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
        _include_elements: bool,
    ) -> Result<Vec<SnapCandidate>, CaptureError> {
        autoreleasepool(|_| {
            let own_pid = exclude_pid.unwrap_or_else(std::process::id) as i32;
            let displays = self.list_displays().unwrap_or_default();
            let virtual_bounds = union_display_bounds(&displays);

            let options =
                CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
            let Some(array) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
                return Ok(Vec::new());
            };

            let count = array.count();
            let mut candidates = Vec::new();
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

                let layer = dict_get_i32(dict, unsafe { kCGWindowLayer }).unwrap_or(0);
                let alpha = dict_get_f64(dict, unsafe { kCGWindowAlpha }).unwrap_or(1.0);
                let on_screen = dict_get_bool(dict, unsafe { kCGWindowIsOnscreen });
                let Some(raw_bounds) = dict_get_cg_rect(dict, unsafe { kCGWindowBounds }) else {
                    continue;
                };
                let app_name =
                    dict_get_string(dict, unsafe { kCGWindowOwnerName }).unwrap_or_default();
                let title = dict_get_string(dict, unsafe { kCGWindowName }).unwrap_or_default();

                let ref_display_bounds =
                    best_display_for_rect(&displays, raw_bounds).or(virtual_bounds);
                if !should_include_window_candidate(
                    &app_name,
                    &title,
                    layer,
                    alpha,
                    on_screen,
                    raw_bounds,
                    ref_display_bounds,
                ) {
                    continue;
                }

                let bounds = match virtual_bounds {
                    Some(vb) => clamp_rect(raw_bounds, vb),
                    None => raw_bounds,
                };
                if bounds.width < 24 || bounds.height < 24 {
                    continue;
                }

                candidates.push(SnapCandidate {
                    bounds,
                    title,
                    app_name,
                    z_order,
                    is_element: false,
                    owner_pid,
                    window_handle: 0,
                });
                z_order += 1;
            }

            // Append each full display at the bottom of Z-order so bare desktop areas snap cleanly.
            for (idx, disp) in displays.iter().enumerate() {
                if disp.bounds.width > 0 && disp.bounds.height > 0 {
                    candidates.push(SnapCandidate {
                        bounds: disp.bounds,
                        title: disp.name.clone(),
                        app_name: disp.name.clone(),
                        z_order: i32::MAX - 1024 + (idx as i32),
                        is_element: false,
                        owner_pid: 0,
                        window_handle: 0,
                    });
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

            let excluded_apps = build_excluded_applications(&content);
            let (excluded_windows, has_external) =
                build_excluded_windows(&content, exclude_window_ids);
            let mut frames = Vec::with_capacity(displays.len());
            for display in displays.iter() {
                frames.push(Self::capture_sc_display(
                    &display,
                    &excluded_apps,
                    &excluded_windows,
                    has_external,
                )?);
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

            let excluded_apps = build_excluded_applications(&content);
            let (excluded_windows, has_external) =
                build_excluded_windows(&content, exclude_window_ids);
            let frame =
                Self::capture_sc_display(&target, &excluded_apps, &excluded_windows, has_external)?;
            let candidates = self
                .list_snap_candidates(None, include_elements)
                .unwrap_or_default();

            Ok(CaptureSession::new(vec![frame], candidates))
        })
    }
}

fn is_own_running_app(app: &SCRunningApplication, own_pid: libc::pid_t) -> bool {
    let same_pid = unsafe { app.processID() } == own_pid;
    let same_bundle = unsafe { app.bundleIdentifier() }
        .to_string()
        .eq_ignore_ascii_case("io.github.nexusyyan.pinex");
    same_pid || same_bundle
}

fn build_excluded_applications(
    content: &SCShareableContent,
) -> Retained<NSArray<SCRunningApplication>> {
    let own_pid = std::process::id() as libc::pid_t;
    let all_apps = unsafe { content.applications() };
    let mut excluded: Vec<Retained<SCRunningApplication>> = Vec::new();
    for app in all_apps.iter() {
        if is_own_running_app(&app, own_pid) {
            excluded.push(app);
        }
    }
    NSArray::from_retained_slice(&excluded)
}

fn build_excluded_windows(
    content: &SCShareableContent,
    exclude_window_ids: &[u32],
) -> (Retained<NSArray<SCWindow>>, bool) {
    let own_pid = std::process::id() as libc::pid_t;
    let id_set: HashSet<u32> = exclude_window_ids.iter().copied().collect();
    let all_windows = unsafe { content.windows() };
    let mut excluded: Vec<Retained<SCWindow>> = Vec::new();
    let mut has_external = false;

    for win in all_windows.iter() {
        let wid = unsafe { win.windowID() };
        let is_own_app = unsafe { win.owningApplication() }
            .map(|app| is_own_running_app(&app, own_pid))
            .unwrap_or(false);
        let explicitly_excluded = id_set.contains(&wid);
        if explicitly_excluded && !is_own_app {
            has_external = true;
        }
        if is_own_app || explicitly_excluded {
            excluded.push(win);
        }
    }

    (NSArray::from_retained_slice(&excluded), has_external)
}

fn union_display_bounds(displays: &[DisplayInfo]) -> Option<RectI32> {
    let first = displays.first()?;
    let mut min_x = first.bounds.x;
    let mut min_y = first.bounds.y;
    let mut max_x = first.bounds.right();
    let mut max_y = first.bounds.bottom();
    for d in &displays[1..] {
        min_x = min_x.min(d.bounds.x);
        min_y = min_y.min(d.bounds.y);
        max_x = max_x.max(d.bounds.right());
        max_y = max_y.max(d.bounds.bottom());
    }
    Some(RectI32::new(
        min_x,
        min_y,
        (max_x - min_x).max(1),
        (max_y - min_y).max(1),
    ))
}

fn best_display_for_rect(displays: &[DisplayInfo], rect: RectI32) -> Option<RectI32> {
    let cx = rect.x + rect.width / 2;
    let cy = rect.y + rect.height / 2;
    displays
        .iter()
        .find(|d| {
            cx >= d.bounds.x
                && cy >= d.bounds.y
                && cx < d.bounds.right()
                && cy < d.bounds.bottom()
        })
        .or_else(|| displays.iter().find(|d| d.is_primary))
        .or_else(|| displays.first())
        .map(|d| d.bounds)
}

/// Filters `CGWindowListCopyWindowInfo` entries to keep genuine visible user windows,
/// modals, popovers, and the menu bar while excluding invisible full-screen overlays
/// and compositor containers (e.g. `cua-driver`, full-screen `Dock`, `WindowManager`).
fn should_include_window_candidate(
    owner: &str,
    title: &str,
    layer: i32,
    alpha: f64,
    on_screen: Option<bool>,
    bounds: RectI32,
    display_bounds: Option<RectI32>,
) -> bool {
    if alpha <= 0.05 || on_screen == Some(false) {
        return false;
    }
    if bounds.width < 24 || bounds.height < 24 {
        return false;
    }
    // Allow standard (0), floating (3), modal (8), utility (19), dock/menubar (20..25), and popups (101).
    let allowed_layer = (0..=25).contains(&layer) || layer == 101;
    if !allowed_layer {
        return false;
    }

    let owner_lc = owner.trim().to_ascii_lowercase();
    if owner_lc == "pinex"
        || owner_lc == "cua-driver"
        || owner_lc == "windowmanager"
        || owner_lc == "wallpaper"
        || owner_lc == "wallpaperagent"
        || owner_lc == "loginwindow"
        || owner_lc == "screencapture"
        || owner_lc == "autofill"
        || owner_lc == "textinputmenuagent"
        || owner_lc == "textinputswitcher"
    {
        return false;
    }

    let covers_screen = display_bounds.is_some_and(|disp| {
        let disp_area = i64::from(disp.width.max(1)) * i64::from(disp.height.max(1));
        let win_area = i64::from(bounds.width.max(1)) * i64::from(bounds.height.max(1));
        win_area * 100 >= disp_area * 92
    });

    // Reject full-screen non-layer-0 system backdrops/compositors (such as the full-screen Dock
    // container at layer=20 whose title becomes "Dock" under Screen Recording TCC) while keeping
    // bounded Menubar (layer=24, ~33px tall), popovers, modals, and real layer-0 full-screen apps.
    if covers_screen && layer != 0 {
        return false;
    }
    if owner_lc == "window server" && covers_screen {
        return false;
    }
    let _ = title;

    true
}

fn dict_get_bool(dict: &CFDictionary, key: &'static CFString) -> Option<bool> {
    let ptr = unsafe { dict.value(cf_str_key(key)) };
    if ptr.is_null() {
        return None;
    }
    if unsafe { CFGetTypeID(ptr) } == unsafe { CFBooleanGetTypeID() } {
        return Some(unsafe { CFBooleanGetValue(ptr) });
    }
    dict_get_i32(dict, key).map(|v| v != 0)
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

/// Pre-warms Chromium/Electron `AXManualAccessibility` for `owner_pid` on a background thread
/// so the first hover hit-test does not stall waiting for lazy AX tree materialization.
pub fn prewarm_ax_pid(owner_pid: i32) {
    if owner_pid <= 0 || !unsafe { AXIsProcessTrusted() } {
        return;
    }
    let need_enable = {
        let cache = AX_MANUAL_ENABLED_PIDS.get_or_init(|| Mutex::new(HashSet::new()));
        if let Ok(mut set) = cache.lock() {
            if set.len() > 64 {
                set.clear();
            }
            set.insert(owner_pid)
        } else {
            false
        }
    };
    if !need_enable {
        return;
    }
    autoreleasepool(|_| {
        if let Some(app_elem) = OwnedCfRef::new(unsafe { AXUIElementCreateApplication(owner_pid) })
        {
            unsafe {
                let _ = AXUIElementSetMessagingTimeout(app_elem.as_ptr(), AX_HIT_TEST_TIMEOUT_SECS);
            }
            let attr_manual = CFString::from_static_str("AXManualAccessibility");
            let attr_ptr = NonNull::from(&*attr_manual).as_ptr().cast::<c_void>();
            unsafe {
                let _ = AXUIElementSetAttributeValue(app_elem.as_ptr(), attr_ptr, kCFBooleanTrue);
            }
        }
    });
}

/// Performs an O(1) deep Accessibility hit-test directly inside `owner_pid` at logical point `pt`,
/// walking `AXParent` up to `AX_MAX_PARENT_HOPS` to build an ordered stack of nested UI sub-element
/// rectangles from tightest leaf element outward (clipped to `clip_bounds`).
///
/// Designed to run on a background worker thread so the AppKit main thread never blocks on AX IPC.
pub fn hit_test_ax_hierarchy(
    owner_pid: i32,
    pt: PointI32,
    clip_bounds: RectI32,
) -> Vec<(RectI32, String)> {
    if owner_pid <= 0 || !unsafe { AXIsProcessTrusted() } {
        return Vec::new();
    }
    prewarm_ax_pid(owner_pid);
    autoreleasepool(|_| {
        let Some(app_elem) = OwnedCfRef::new(unsafe { AXUIElementCreateApplication(owner_pid) })
        else {
            return Vec::new();
        };
        unsafe {
            let _ = AXUIElementSetMessagingTimeout(app_elem.as_ptr(), AX_HIT_TEST_TIMEOUT_SECS);
        }

        let mut hit_ptr: *const c_void = ptr::null();
        let status = unsafe {
            AXUIElementCopyElementAtPosition(
                app_elem.as_ptr(),
                pt.x as f32,
                pt.y as f32,
                &mut hit_ptr,
            )
        };
        if status != K_AX_ERROR_SUCCESS {
            return Vec::new();
        }
        let Some(mut current) = OwnedCfRef::new(hit_ptr) else {
            return Vec::new();
        };

        let attr_parent = CFString::from_static_str("AXParent");
        let attr_frame = CFString::from_static_str("AXFrame");
        let attr_pos = CFString::from_static_str("AXPosition");
        let attr_size = CFString::from_static_str("AXSize");
        let mut results: Vec<(RectI32, String)> = Vec::new();

        for _ in 0..AX_MAX_PARENT_HOPS {
            if let Some(raw_rect) =
                ax_element_bounds(current.as_ptr(), &attr_frame, &attr_pos, &attr_size)
            {
                let clipped = clamp_rect(raw_rect, clip_bounds);
                let contains_cursor = pt.x >= clipped.x
                    && pt.y >= clipped.y
                    && pt.x < clipped.right()
                    && pt.y < clipped.bottom();
                if contains_cursor
                    && clipped.width >= 16
                    && clipped.height >= 16
                    && (clipped.width < clip_bounds.width.saturating_sub(4)
                        || clipped.height < clip_bounds.height.saturating_sub(4))
                {
                    let duplicate = results.iter().any(|(existing, _)| {
                        (existing.x - clipped.x).abs() <= 4
                            && (existing.y - clipped.y).abs() <= 4
                            && (existing.width - clipped.width).abs() <= 4
                            && (existing.height - clipped.height).abs() <= 4
                    });
                    if !duplicate {
                        results.push((clipped, String::new()));
                    }
                }
            }

            match ax_copy_attr(current.as_ptr(), &attr_parent) {
                Some(parent) => current = parent,
                None => break,
            }
        }

        // Order tightest (smallest area) sub-element first, expanding outward to parent containers.
        results.sort_by_key(|(r, _)| i64::from(r.width) * i64::from(r.height));
        results
    })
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

fn ax_element_bounds(
    element: *const c_void,
    attr_frame: &CFRetained<CFString>,
    attr_pos: &CFRetained<CFString>,
    attr_size: &CFRetained<CFString>,
) -> Option<RectI32> {
    // Fast single-IPC path supported by AppKit, Chromium, Electron, and WebKit.
    if let Some(frame_val) = ax_copy_attr(element, attr_frame) {
        let mut rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
        let ok = unsafe {
            AXValueGetValue(
                frame_val.as_ptr(),
                K_AX_VALUE_TYPE_CGRECT,
                (&mut rect as *mut CGRect).cast::<c_void>(),
            )
        };
        if ok && rect.size.width > 0.0 && rect.size.height > 0.0 {
            return Some(RectI32::new(
                rect.origin.x.round() as i32,
                rect.origin.y.round() as i32,
                rect.size.width.round() as i32,
                rect.size.height.round() as i32,
            ));
        }
    }

    let pos_val = ax_copy_attr(element, attr_pos)?;
    let size_val = ax_copy_attr(element, attr_size)?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::{CGDisplayCopyDisplayMode, CGDisplayMode};

    #[test]
    fn resolve_backing_dimensions_handles_retina_scaled_and_rotated_modes() {
        // Scaled Retina (e.g. 1470x956 logical -> 2940x1912 backing pixels).
        assert_eq!(
            resolve_backing_dimensions(1470, 956, Some((1470, 956, 2940, 1912)), Some(2.0)),
            (2940, 1912)
        );
        // Standard 1x non-Retina monitor.
        assert_eq!(
            resolve_backing_dimensions(1920, 1080, Some((1920, 1080, 1920, 1080)), Some(1.0)),
            (1920, 1080)
        );
        // 90-degree rotated 4K Retina display (bounds swapped vs mode).
        assert_eq!(
            resolve_backing_dimensions(1080, 1920, Some((1920, 1080, 3840, 2160)), Some(2.0)),
            (2160, 3840)
        );
        // Fallback when CGDisplayCopyDisplayMode is unavailable but filter reports 2x scale.
        assert_eq!(
            resolve_backing_dimensions(1512, 982, None, Some(2.0)),
            (3024, 1964)
        );
    }

    #[test]
    fn should_include_window_candidate_filters_invisible_helpers_and_keeps_dialogs() {
        let display = Some(RectI32::new(0, 0, 1470, 956));
        // Invisible cua-driver full-screen overlay must be rejected.
        assert!(!should_include_window_candidate(
            "cua-driver",
            "",
            0,
            1.0,
            Some(true),
            RectI32::new(0, 0, 1470, 956),
            display,
        ));
        // Full-screen Dock container at layer 20 must be rejected even when TCC reveals its title.
        assert!(!should_include_window_candidate(
            "\u{7a0b}\u{5e8f}\u{575e}",
            "Dock",
            20,
            1.0,
            Some(true),
            RectI32::new(0, 0, 1470, 956),
            display,
        ));
        // Own Pinex worker windows must be rejected.
        assert!(!should_include_window_candidate(
            "Pinex",
            "Pinex Tray",
            3,
            1.0,
            Some(true),
            RectI32::new(1100, 32, 340, 432),
            display,
        ));
        // Real modal dialog (e.g. SecurityAgent Keychain prompt at layer 8) must be INCLUDED.
        assert!(should_include_window_candidate(
            "SecurityAgent",
            "",
            8,
            1.0,
            Some(true),
            RectI32::new(500, 200, 460, 210),
            display,
        ));
        // Real menu bar strip at layer 24 must be INCLUDED.
        assert!(should_include_window_candidate(
            "Window Server",
            "Menubar",
            24,
            1.0,
            Some(true),
            RectI32::new(0, 0, 1470, 33),
            display,
        ));
        // Normal user window must be INCLUDED.
        assert!(should_include_window_candidate(
            "Antigravity",
            "pinex",
            0,
            1.0,
            Some(true),
            RectI32::new(0, 33, 1470, 849),
            display,
        ));
    }

    #[test]
    fn list_displays_reports_backing_scale_matching_display_mode() {
        let backend = MacOsCaptureBackend::new();
        let displays = match backend.list_displays() {
            Ok(d) => d,
            // Headless CI runners or sleeping displays legitimately report zero active displays.
            Err(CaptureError::NoDisplays) => return,
            Err(err) => panic!("unexpected list_displays error: {err}"),
        };
        assert!(!displays.is_empty());

        for display in displays {
            let Some(mode) = CGDisplayCopyDisplayMode(display.id) else {
                continue;
            };
            let mode_w = CGDisplayMode::width(Some(&mode));
            let mode_pw = CGDisplayMode::pixel_width(Some(&mode));
            if mode_w > 0 && mode_pw > 0 {
                let expected_scale = (mode_pw as f64) / (mode_w as f64);
                assert!(
                    (display.scale_factor - expected_scale).abs() < 0.05,
                    "display {} reported scale_factor={} but CGDisplayMode pixel_width/width is {} ({}/{})",
                    display.id,
                    display.scale_factor,
                    expected_scale,
                    mode_pw,
                    mode_w
                );
            }
        }
    }
}
