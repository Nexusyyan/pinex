//! Windows capture backend using Per-Monitor DPI display enumeration, GDI
//! BitBlt/DIB capture with RAII cleanup, and EnumWindows + DWM extended frame bounds.

#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::mem::size_of;

use pinex_core::geometry::{DisplayInfo, PointI32, RectI32, clamp_rect};
use pinex_core::image_buf::RgbaBuffer;
use tracing::debug;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFOEXW, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

use crate::{
    CaptureBackend, CaptureError, CaptureSession, DisplayFrame, PermissionStatus, SnapCandidate,
};

const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

/// Windows does not gate desktop screen capture or window enumeration behind TCC prompts.
pub fn check_permissions() -> PermissionStatus {
    PermissionStatus {
        screen_recording: true,
        accessibility: true,
    }
}

/// Native Windows capture backend.
#[derive(Debug, Default)]
pub struct WindowsCaptureBackend;

impl WindowsCaptureBackend {
    pub fn new() -> Self {
        Self
    }
}

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

struct MemoryDcGuard(HDC);
impl Drop for MemoryDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

struct MonitorEnumContext {
    displays: Vec<DisplayInfo>,
    next_id: u32,
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut MonitorEnumContext) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() } {
        return BOOL(1);
    }

    let r = info.monitorInfo.rcMonitor;
    let width = (r.right - r.left).max(0);
    let height = (r.bottom - r.top).max(0);
    if width == 0 || height == 0 {
        return BOOL(1);
    }

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    let scale_factor = if unsafe {
        GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
    } && dpi_x > 0
    {
        f64::from(dpi_x) / 96.0
    } else {
        1.0
    };

    let nul = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let name = String::from_utf16_lossy(&info.szDevice[..nul]);
    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;

    ctx.displays.push(DisplayInfo {
        id: ctx.next_id,
        name: if name.is_empty() {
            format!("Display {}", ctx.next_id)
        } else {
            name
        },
        bounds: RectI32::new(r.left, r.top, width, height),
        scale_factor,
        is_primary,
    });
    ctx.next_id = ctx.next_id.saturating_add(1);
    BOOL(1)
}

struct WindowEnumContext {
    exclude_pid: u32,
    z_order: i32,
    candidates: Vec<SnapCandidate>,
}

unsafe extern "system" fn window_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut WindowEnumContext) };

    if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
        return BOOL(1);
    }

    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 || pid == ctx.exclude_pid {
        return BOOL(1);
    }

    // Skip cloaked UWP/virtual-desktop windows.
    let mut cloaked: u32 = 0;
    let cloaked_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
    };
    if cloaked_ok && cloaked != 0 {
        return BOOL(1);
    }

    // Prefer DWMWA_EXTENDED_FRAME_BOUNDS to exclude invisible Win10/11 drop shadows.
    let mut rect = RECT::default();
    let got_rect = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut rect).is_ok()
    };
    if !got_rect {
        return BOOL(1);
    }

    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < 24 || height < 24 {
        return BOOL(1);
    }

    let mut title_buf = [0_u16; 256];
    let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
    } else {
        String::new()
    };

    let app_name = query_process_basename(pid).unwrap_or_else(|| "Application".to_string());
    if app_name.eq_ignore_ascii_case("pinex.exe") {
        return BOOL(1);
    }

    let mut class_buf = [0_u16; 128];
    let class_len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
    let class_name = if class_len > 0 {
        String::from_utf16_lossy(&class_buf[..class_len as usize])
    } else {
        String::new()
    };
    if class_name == "Progman"
        || class_name == "WorkerW"
        || class_name == "Shell_SecondaryTrayWnd"
        || (title.is_empty() && app_name.eq_ignore_ascii_case("explorer.exe"))
    {
        return BOOL(1);
    }

    ctx.candidates.push(SnapCandidate {
        bounds: RectI32::new(rect.left, rect.top, width, height),
        title,
        app_name,
        z_order: ctx.z_order,
        is_element: false,
        owner_pid: pid as i32,
    });
    ctx.z_order += 1;
    BOOL(1)
}

/// Returns usable per-monitor work areas (`MONITORINFO.rcWork`, excluding the Windows Taskbar)
/// so floating capture toolbars and scroll HUDs never get obscured by the Taskbar.
pub fn list_work_areas() -> Vec<RectI32> {
    unsafe extern "system" fn work_area_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<RectI32>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() }
        {
            let w = info.monitorInfo.rcWork;
            let width = (w.right - w.left).max(0);
            let height = (w.bottom - w.top).max(0);
            if width > 0 && height > 0 {
                out.push(RectI32::new(w.left, w.top, width, height));
            }
        }
        BOOL(1)
    }

    let mut areas = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(work_area_proc),
            LPARAM((&mut areas as *mut Vec<RectI32>) as isize),
        )
    };
    areas
}

/// Performs a deep Windows UI Automation (`IUIAutomation::ElementFromPoint`) hit-test at `pt`
/// and walks parent UI elements up to 12 hops inside `clip_bounds`, ordered tightest-first.
///
/// Designed to run on a background worker thread (`COINIT_MULTITHREADED`) so the Win32 overlay
/// message loop never stalls on slow COM/UIA providers.
pub fn hit_test_uia_hierarchy(
    owner_pid: i32,
    pt: PointI32,
    clip_bounds: RectI32,
) -> Vec<(RectI32, String)> {
    if owner_pid <= 0 {
        return Vec::new();
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = hr.is_ok();

    let result = (|| -> Option<Vec<(RectI32, String)>> {
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
        let walker = unsafe { uia.RawViewWalker().ok()? };
        let mut current = unsafe { uia.ElementFromPoint(POINT { x: pt.x, y: pt.y }).ok()? };
        let mut rects: Vec<(RectI32, String)> = Vec::new();

        for _ in 0..12 {
            if let Ok(elem_pid) = unsafe { current.CurrentProcessId() }
                && elem_pid != owner_pid
                && !rects.is_empty()
            {
                break;
            }
            if let Ok(raw) = unsafe { current.CurrentBoundingRectangle() } {
                let raw_rect = RectI32::new(
                    raw.left,
                    raw.top,
                    (raw.right - raw.left).max(0),
                    (raw.bottom - raw.top).max(0),
                );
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
                    let dup = rects.iter().any(|(existing, _)| {
                        (existing.x - clipped.x).abs() <= 4
                            && (existing.y - clipped.y).abs() <= 4
                            && (existing.width - clipped.width).abs() <= 4
                            && (existing.height - clipped.height).abs() <= 4
                    });
                    if !dup {
                        rects.push((clipped, String::new()));
                    }
                }
            }
            match unsafe { walker.GetParentElement(&current) } {
                Ok(parent) => current = parent,
                Err(_) => break,
            }
        }

        rects.sort_by_key(|(r, _)| i64::from(r.width) * i64::from(r.height));
        Some(rects)
    })()
    .unwrap_or_default();

    if need_uninit {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

fn query_process_basename(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
    let mut buf = [0_u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/']).next().map(ToString::to_string)
}

fn capture_rect_gdi(bounds: RectI32) -> Result<RgbaBuffer, CaptureError> {
    if bounds.width <= 0 || bounds.height <= 0 {
        return Err(CaptureError::InvalidRegion(format!(
            "empty display bounds {}x{}",
            bounds.width, bounds.height
        )));
    }
    let width = bounds.width as u32;
    let height = bounds.height as u32;

    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err(CaptureError::CaptureFailed("GetDC(NULL) failed".to_string()));
    }

    let mem_dc = MemoryDcGuard(unsafe { CreateCompatibleDC(Some(screen_dc.0)) });
    if mem_dc.0.is_invalid() {
        return Err(CaptureError::CaptureFailed(
            "CreateCompatibleDC failed".to_string(),
        ));
    }

    let bmp = BitmapGuard(unsafe {
        CreateCompatibleBitmap(screen_dc.0, bounds.width, bounds.height)
    });
    if bmp.0.is_invalid() {
        return Err(CaptureError::CaptureFailed(
            "CreateCompatibleBitmap failed".to_string(),
        ));
    }

    let prev = unsafe { SelectObject(mem_dc.0, HGDIOBJ(bmp.0.0)) };
    let blit_res = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            bounds.width,
            bounds.height,
            Some(screen_dc.0),
            bounds.x,
            bounds.y,
            SRCCOPY | CAPTUREBLT,
        )
    };
    if let Err(err) = blit_res {
        unsafe {
            let _ = SelectObject(mem_dc.0, prev);
        }
        return Err(CaptureError::CaptureFailed(format!("BitBlt failed: {err}")));
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bounds.width,
            // Negative height requests a top-down DIB directly matching RgbaBuffer layout.
            biHeight: -bounds.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| CaptureError::CaptureFailed("DIB size overflow".to_string()))?;
    let mut pixels = vec![0_u8; byte_len];

    let lines = unsafe {
        GetDIBits(
            mem_dc.0,
            bmp.0,
            0,
            height,
            Some(pixels.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = SelectObject(mem_dc.0, prev);
    }

    if lines == 0 {
        return Err(CaptureError::CaptureFailed("GetDIBits returned 0 lines".to_string()));
    }

    // Swizzle BGRA -> RGBA and force opaque alpha on captured screen pixels.
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }

    RgbaBuffer::from_raw(width, height, pixels)
        .map_err(|e| CaptureError::CaptureFailed(e.to_string()))
}

impl CaptureBackend for WindowsCaptureBackend {
    fn backend_name(&self) -> &'static str {
        "windows-gdi-dwm"
    }

    fn check_permissions(&self) -> PermissionStatus {
        check_permissions()
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        let mut ctx = MonitorEnumContext {
            displays: Vec::new(),
            next_id: 1,
        };
        let ok = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(monitor_enum_proc),
                LPARAM((&mut ctx as *mut MonitorEnumContext) as isize),
            )
            .as_bool()
        };
        if !ok || ctx.displays.is_empty() {
            return Err(CaptureError::NoDisplays);
        }
        Ok(ctx.displays)
    }

    fn list_snap_candidates(
        &self,
        exclude_pid: Option<u32>,
        _include_elements: bool,
    ) -> Result<Vec<SnapCandidate>, CaptureError> {
        let mut ctx = WindowEnumContext {
            exclude_pid: exclude_pid.unwrap_or_else(std::process::id),
            z_order: 0,
            candidates: Vec::new(),
        };
        let _ = unsafe {
            EnumWindows(
                Some(window_enum_proc),
                LPARAM((&mut ctx as *mut WindowEnumContext) as isize),
            )
        };
        // Append full display bounds at the bottom of Z-order so bare desktop areas snap cleanly.
        if let Ok(displays) = self.list_displays() {
            for (idx, disp) in displays.into_iter().enumerate() {
                if disp.bounds.width > 0 && disp.bounds.height > 0 {
                    ctx.candidates.push(SnapCandidate {
                        bounds: disp.bounds,
                        title: disp.name.clone(),
                        app_name: disp.name,
                        z_order: i32::MAX - 1024 + (idx as i32),
                        is_element: false,
                        owner_pid: 0,
                    });
                }
            }
        }
        debug!(count = ctx.candidates.len(), "enumerated Win32 snap windows");
        Ok(ctx.candidates)
    }

    fn capture_all_displays(
        &self,
        _exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        let displays = self.list_displays()?;
        let mut frames = Vec::with_capacity(displays.len());
        for display in displays {
            let buffer = capture_rect_gdi(display.bounds)?;
            frames.push(DisplayFrame { display, buffer });
        }
        let candidates = self.list_snap_candidates(None, include_elements)?;
        Ok(CaptureSession::new(frames, candidates))
    }

    fn capture_display(
        &self,
        display_id: u32,
        _exclude_window_ids: &[u32],
        include_elements: bool,
    ) -> Result<CaptureSession, CaptureError> {
        let displays = self.list_displays()?;
        let display = displays
            .into_iter()
            .find(|d| d.id == display_id)
            .ok_or(CaptureError::DisplayNotFound(display_id))?;
        let buffer = capture_rect_gdi(display.bounds)?;
        let candidates = self.list_snap_candidates(None, include_elements)?;
        Ok(CaptureSession::new(vec![DisplayFrame { display, buffer }], candidates))
    }
}
