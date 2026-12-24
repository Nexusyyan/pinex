//! Native Win32 anti-aliased PixPin-grade capture HUD renderer (`CreateDIBSection` + `tiny-skia` + GDI ClearType).
//!
//! High-FPS 4K/HiDPI architecture:
//! - Precomputes BGRA backdrop and pre-dimmed scrim backdrop once on overlay open (zero per-frame full-screen swizzle or scrim alpha-blend)
//! - Allocates one persistent 32-bit top-down `CreateDIBSection` back buffer for the session (zero per-frame `CreateCompatibleBitmap` / `SetDIBitsToDevice` churn)
//! - Performs dirty-rect incremental restoration + compact local `tiny-skia` HUD overlays + cached GDI `HFONT` ClearType text + partial `BitBlt`
//! - Caches committed annotations so live drawing previews never recompute prior mosaic/Gaussian blurs
//! - Scales every HUD dimension, icon, handle, badge, loupe, and font by the active monitor's DPI scale factor

#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use pinex_canvas::doc::{AnnotationId, AnnotationOp, AnnotationTool, ColorRgba, PointF32};
use pinex_canvas::loupe::MagnifierSampler;
use pinex_canvas::render::{render_annotated_with_scales, render_op_onto_pixmap};
use pinex_capture::{CaptureSession, DisplayFrame, SnapCandidate, VisualSnapIndex};
use pinex_core::geometry::{PointI32, RectI32};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut, Rect, Stroke,
    Transform,
};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteDC, DeleteObject, DrawTextW, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_MEDIUM, FW_SEMIBOLD, GetDC, HBITMAP, HDC, HFONT,
    HGDIOBJ, OUT_DEFAULT_PRECIS, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::HCURSOR;
use windows::core::PCWSTR;

use crate::state::{CaptureController, CapturePhase, ControllerOutcome, resize_handle_centers};
use crate::toolbar::{
    HudPalette, StyleOption, ToolbarAction, ToolbarButton, ToolbarLayout, ToolbarPlacement,
    UiLocale, UiTheme, hud_labels,
};

const SCRIM_ALPHA: u8 = 108;

/// Persistent 32-bit top-down BGRA DIB section reused across the entire overlay session.
pub(crate) struct PersistentDibSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    prev_obj: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    byte_len: usize,
}

impl PersistentDibSurface {
    fn create(ref_hdc: HDC, width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))?;
        let mem_dc = unsafe { CreateCompatibleDC(Some(ref_hdc)) };
        if mem_dc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down BGRA matching backdrop_bgra layout
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw_bits: *mut c_void = ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0)
        };
        let Ok(bitmap) = bitmap else {
            unsafe {
                let _ = DeleteDC(mem_dc);
            }
            return None;
        };
        if bitmap.is_invalid() || raw_bits.is_null() {
            unsafe {
                if !bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                }
                let _ = DeleteDC(mem_dc);
            }
            return None;
        }
        let prev_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(bitmap.0)) };
        Some(Self {
            mem_dc,
            bitmap,
            prev_obj,
            bits: raw_bits.cast::<u8>(),
            width,
            height,
            byte_len,
        })
    }

    #[inline]
    fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.byte_len) }
    }

    fn destroy(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.prev_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.prev_obj);
                    self.prev_obj = HGDIOBJ::default();
                }
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                    self.bitmap = HBITMAP::default();
                }
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
        }
        self.bits = ptr::null_mut();
        self.byte_len = 0;
    }
}

impl Drop for PersistentDibSurface {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Cached committed annotations for the active selection so dragging a preview or hovering
/// the toolbar never recomputes or recopies the full selection.
pub(crate) struct CommittedAnnotationCache {
    pub sel: RectI32,
    pub doc_len: usize,
    pub last_op_id: u64,
    pub style_scale_bits: u32,
    pub bgra: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// Shared runtime state held by the Win32 capture overlay HWND.
pub(crate) struct OverlayWindowState {
    pub controller: CaptureController,
    pub session: Option<CaptureSession>,
    pub visual_snap: Option<VisualSnapIndex>,
    pub backdrop_bgra: Vec<u8>,
    pub dimmed_bgra: Vec<u8>,
    pub backdrop_w: u32,
    pub backdrop_h: u32,
    pub dib_surface: Option<PersistentDibSurface>,
    pub font_cache: HashMap<(i32, bool), HFONT>,
    pub prev_clear_rect: Option<RectI32>,
    pub prev_hud_rects: Vec<RectI32>,
    pub prev_ann_sig: Option<(RectI32, usize, u64, u32)>,
    pub prev_preview_local: Option<RectI32>,
    pub ann_cache: Option<CommittedAnnotationCache>,
    pub last_blitted_pixels: u64,
    pub theme: UiTheme,
    pub palette: HudPalette,
    pub edit_hwnd: Option<HWND>,
    pub edit_font: Option<HFONT>,
    pub edit_bg_brush: Option<windows::Win32::Graphics::Gdi::HBRUSH>,
    pub callback: Option<crate::events::NativeUiCallback>,
    pub hovered_action: Option<ToolbarAction>,
    pub hovered_style_index: Option<usize>,
    pub last_mouse_pos: Option<PointI32>,
    pub last_cursor_id: usize,
    pub cached_cursor: HCURSOR,
    pub last_uia_owner_pid: i32,
    pub last_uia_elements: Vec<SnapCandidate>,
    pub submitted_uia_gen: u64,
    pub applied_uia_gen: u64,
    pub uia_worker: Option<crate::windows::overlay::AsyncUiaWorker>,
    pub pending_left_up_outcome: Option<ControllerOutcome>,
    pub pending_right_up_outcome: Option<ControllerOutcome>,
}

impl OverlayWindowState {
    pub fn release_gdi_resources(&mut self) {
        if let Some(mut dib) = self.dib_surface.take() {
            dib.destroy();
        }
        for (_, font) in self.font_cache.drain() {
            if !font.is_invalid() {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }
        self.prev_clear_rect = None;
        self.prev_hud_rects.clear();
        self.prev_ann_sig = None;
        self.prev_preview_local = None;
        self.ann_cache = None;
        self.last_blitted_pixels = 0;
    }
}

struct PendingText {
    text: String,
    rect: RectI32,
    color: ColorRgba,
    font_px: i32,
    semibold: bool,
    centered: bool,
}

#[inline]
fn scale_i32(logical: i32, dpi_scale: f32) -> i32 {
    ((logical as f32) * dpi_scale).round().max(1.0) as i32
}

#[inline]
fn scale_f32(logical: f32, dpi_scale: f32) -> f32 {
    logical * dpi_scale
}

/// Composites all captured display frames into a pair of virtual-desktop BGRA backdrops:
/// `(bright_bgra, dimmed_bgra, width, height)` so every `WM_PAINT` avoids full-screen swizzling
/// and full-screen CPU scrim alpha blending.
pub(crate) fn build_virtual_backdrops_bgra(
    session: &CaptureSession,
) -> (Vec<u8>, Vec<u8>, u32, u32) {
    let vb = session.virtual_bounds();
    let w = vb.width.max(1) as u32;
    let h = vb.height.max(1) as u32;
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return (Vec::new(), Vec::new(), 0, 0);
    };
    let mut bright = vec![0u8; byte_len];
    for px in bright.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }

    for frame in session.frames() {
        blit_display_frame_into_virtual_bgra(&mut bright, w, h, vb, frame);
    }

    let mut dimmed = vec![0u8; byte_len];
    let inv_alpha = u32::from(255u8 - SCRIM_ALPHA);
    for (dst, src) in dimmed
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(bright.as_chunks::<4>().0.iter())
    {
        dst[0] = ((u32::from(src[0]) * inv_alpha + 127) / 255) as u8;
        dst[1] = ((u32::from(src[1]) * inv_alpha + 127) / 255) as u8;
        dst[2] = ((u32::from(src[2]) * inv_alpha + 127) / 255) as u8;
        dst[3] = 255;
    }
    (bright, dimmed, w, h)
}

fn blit_display_frame_into_virtual_bgra(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    vb: RectI32,
    frame: &DisplayFrame,
) {
    let src_w = frame.buffer.width();
    let src_h = frame.buffer.height();
    let dw = frame.display.bounds.width.max(0) as u32;
    let dh = frame.display.bounds.height.max(0) as u32;
    if src_w == 0 || src_h == 0 || dw == 0 || dh == 0 {
        return;
    }
    let ox = (frame.display.bounds.x - vb.x).max(0) as u32;
    let oy = (frame.display.bounds.y - vb.y).max(0) as u32;
    let copy_w = dw.min(dst_w.saturating_sub(ox));
    let copy_h = dh.min(dst_h.saturating_sub(oy));
    let src = frame.buffer.pixels();

    if src_w == dw && src_h == dh {
        let row_pixels = copy_w as usize;
        for y in 0..copy_h {
            let s_off = ((y as usize) * (src_w as usize)) * 4;
            let d_off = (((oy + y) as usize) * (dst_w as usize) + (ox as usize)) * 4;
            let s_slice = &src[s_off..s_off + row_pixels * 4];
            let d_slice = &mut dst[d_off..d_off + row_pixels * 4];
            for (dpx, spx) in d_slice
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(s_slice.as_chunks::<4>().0.iter())
            {
                dpx[0] = spx[2];
                dpx[1] = spx[1];
                dpx[2] = spx[0];
                dpx[3] = 255;
            }
        }
    } else {
        let sx = f64::from(src_w) / f64::from(dw);
        let sy = f64::from(src_h) / f64::from(dh);
        for y in 0..copy_h {
            let src_y = ((f64::from(y) * sy).floor() as u32).min(src_h - 1);
            let s_row = (src_y as usize) * (src_w as usize) * 4;
            let d_row = ((oy + y) as usize) * (dst_w as usize) * 4;
            for x in 0..copy_w {
                let src_x = ((f64::from(x) * sx).floor() as u32).min(src_w - 1);
                let s_off = s_row + (src_x as usize) * 4;
                let d_off = d_row + ((ox + x) as usize) * 4;
                dst[d_off] = src[s_off + 2];
                dst[d_off + 1] = src[s_off + 1];
                dst[d_off + 2] = src[s_off];
                dst[d_off + 3] = 255;
            }
        }
    }
}

/// Presents an incremental frame immediately via `GetDC(hwnd)`, bypassing low-priority `WM_PAINT`
/// queueing and avoiding whole-screen OS update regions on 4K high-refresh displays.
pub(crate) fn present_overlay_incremental(hwnd: HWND, state: &mut OverlayWindowState) {
    if hwnd.is_invalid() {
        return;
    }
    let hdc = unsafe { GetDC(Some(hwnd)) };
    if hdc.is_invalid() {
        return;
    }
    paint_overlay_frame(hdc, None, state);
    unsafe {
        let _ = ReleaseDC(Some(hwnd), hdc);
    }
}

/// Handles `WM_PAINT`: initializes the persistent DIB on first paint, or blits the OS-exposed
/// `paint_rect` straight from the already up-to-date persistent DIB in < 0.2 ms.
pub(crate) fn present_overlay_wm_paint(hdc: HDC, paint_rect: RECT, state: &mut OverlayWindowState) {
    let w = state.backdrop_w;
    let h = state.backdrop_h;
    if let Some(dib) = state.dib_surface.as_ref()
        && dib.width == w
        && dib.height == h
    {
        let full = RectI32::new(0, 0, w as i32, h as i32);
        let os_rect = RectI32::new(
            paint_rect.left,
            paint_rect.top,
            (paint_rect.right - paint_rect.left).max(0),
            (paint_rect.bottom - paint_rect.top).max(0),
        );
        if let Some(r) = intersect_rect(os_rect, full) {
            unsafe {
                let _ = BitBlt(
                    hdc,
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    Some(dib.mem_dc),
                    r.x,
                    r.y,
                    SRCCOPY,
                );
            }
            state.last_blitted_pixels = (r.width as u64) * (r.height as u64);
        }
        return;
    }
    paint_overlay_frame(hdc, Some(paint_rect), state);
}

/// Paints the Win32 capture overlay incrementally into `hdc` using the persistent `CreateDIBSection`.
///
/// Typical 4K hover-move or annotation-drag frames push < 3% of screen pixels instead of > 260 MB,
/// sustaining native 160 Hz responsiveness with zero DWM full-surface upload stalls.
pub(crate) fn paint_overlay_frame(
    hdc: HDC,
    os_paint_rect: Option<RECT>,
    state: &mut OverlayWindowState,
) {
    let w = state.backdrop_w;
    let h = state.backdrop_h;
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || state.backdrop_bgra.len() != expected || state.dimmed_bgra.len() != expected
    {
        return;
    }

    let full_bounds = RectI32::new(0, 0, w as i32, h as i32);
    let mut full_repaint = false;
    let needs_new_dib = match state.dib_surface.as_ref() {
        Some(existing) => existing.width != w || existing.height != h,
        None => true,
    };
    if needs_new_dib {
        if let Some(mut old) = state.dib_surface.take() {
            old.destroy();
        }
        let Some(mut dib) = PersistentDibSurface::create(hdc, w, h) else {
            return;
        };
        dib.pixels_mut().copy_from_slice(&state.dimmed_bgra);
        state.dib_surface = Some(dib);
        state.prev_clear_rect = None;
        state.prev_hud_rects.clear();
        state.prev_ann_sig = None;
        state.prev_preview_local = None;
        full_repaint = true;
    }

    let vb = state.controller.virtual_bounds();
    let active_rect = state
        .controller
        .selection()
        .or_else(|| state.controller.hover_snap().map(|s| s.bounds));

    let cur_clear_local = active_rect.and_then(|r| {
        intersect_rect(
            RectI32::new(r.x - vb.x, r.y - vb.y, r.width, r.height),
            full_bounds,
        )
    });

    // Resolve monitor-accurate DPI scale for active selection / cursor so mixed-DPI setups stay crisp.
    let dpi_scale = resolve_overlay_dpi_scale(state, active_rect);

    let phase_annotating = *state.controller.phase() == CapturePhase::Annotating;
    let preview_op = if phase_annotating {
        build_live_preview_op(&state.controller)
    } else {
        None
    };

    // Ensure committed annotation cache is up to date without cloning its buffer every frame.
    let cur_ann_sig = if phase_annotating && !state.controller.doc().is_empty() {
        active_rect.and_then(|sel| {
            if sel.width > 0 && sel.height > 0 {
                ensure_committed_annotation_cache(state, sel, dpi_scale)
            } else {
                None
            }
        })
    } else {
        None
    };
    let coord_scale = active_rect
        .and_then(|sel| {
            state
                .session
                .as_ref()
                .map(|s| s.effective_scale_for_rect(&sel) as f32)
        })
        .unwrap_or(1.0);

    let mut dirty_rects: Vec<RectI32> = Vec::with_capacity(28);
    let mut next_hud_rects: Vec<RectI32> = Vec::with_capacity(16);
    let mut texts: Vec<PendingText> = Vec::with_capacity(12);

    let prev_clear = state.prev_clear_rect;
    let prev_hud = std::mem::take(&mut state.prev_hud_rects);
    let prev_ann_sig = state.prev_ann_sig;
    let prev_preview_local = state.prev_preview_local;
    let mut next_preview_local: Option<RectI32> = None;
    let mut dib = state.dib_surface.take().expect("dib initialized above");

    {
        let dib_pixels = dib.pixels_mut();

        // 1. Restore previous HUD rects to dimmed backdrop.
        for &r in &prev_hud {
            if let Some(clamped) = intersect_rect(r, full_bounds) {
                copy_rect_bgra(dib_pixels, &state.dimmed_bgra, w, clamped);
                dirty_rects.push(clamped);
            }
        }

        // 2. Restore areas that left the bright selection back to dimmed backdrop.
        if let Some(old_c) = prev_clear {
            match cur_clear_local {
                None => {
                    copy_rect_bgra(dib_pixels, &state.dimmed_bgra, w, old_c);
                    dirty_rects.push(old_c);
                }
                Some(new_c) if new_c != old_c => {
                    for strip in subtract_rect(old_c, new_c) {
                        copy_rect_bgra(dib_pixels, &state.dimmed_bgra, w, strip);
                        dirty_rects.push(strip);
                    }
                }
                _ => {}
            }
        }

        // 3. Populate bright selection pixels + committed annotations + compact local live preview.
        if let Some(new_c) = cur_clear_local {
            let sel_origin_x = active_rect.map_or(new_c.x, |s| s.x - vb.x);
            let sel_origin_y = active_rect.map_or(new_c.y, |s| s.y - vb.y);

            if let (Some(sig), Some(cache)) = (cur_ann_sig, state.ann_cache.as_ref()) {
                let needs_full_ann_blit = prev_ann_sig != Some(sig) || prev_clear != Some(new_c);
                if needs_full_ann_blit {
                    blit_local_bgra(
                        dib_pixels,
                        w,
                        h,
                        sel_origin_x,
                        sel_origin_y,
                        cache.sel.width.max(0) as u32,
                        cache.sel.height.max(0) as u32,
                        &cache.bgra,
                        cache.w,
                        cache.h,
                    );
                    dirty_rects.push(new_c);
                } else {
                    // Zero full-selection copy on mouse hover or live preview drag: restore ONLY
                    // small patches erased by old HUD chrome or the previous preview bounding box.
                    for &r in &prev_hud {
                        if let Some(overlap) = intersect_rect(r, new_c) {
                            restore_subrect_from_ann_cache(
                                dib_pixels,
                                w,
                                h,
                                sel_origin_x,
                                sel_origin_y,
                                cache,
                                overlap,
                            );
                            dirty_rects.push(overlap);
                        }
                    }
                    if let Some(old_prev) = prev_preview_local
                        && let Some(overlap) = intersect_rect(old_prev, new_c)
                    {
                        restore_subrect_from_ann_cache(
                            dib_pixels,
                            w,
                            h,
                            sel_origin_x,
                            sel_origin_y,
                            cache,
                            overlap,
                        );
                        dirty_rects.push(overlap);
                    }
                }
            } else if prev_ann_sig.is_some() {
                // Committed annotations were just undone/cleared: restore clean bright backdrop.
                copy_rect_bgra(dib_pixels, &state.backdrop_bgra, w, new_c);
                dirty_rects.push(new_c);
            } else {
                match prev_clear {
                    None => {
                        copy_rect_bgra(dib_pixels, &state.backdrop_bgra, w, new_c);
                        dirty_rects.push(new_c);
                    }
                    Some(old_c) if old_c != new_c => {
                        for strip in subtract_rect(new_c, old_c) {
                            copy_rect_bgra(dib_pixels, &state.backdrop_bgra, w, strip);
                            dirty_rects.push(strip);
                        }
                    }
                    _ => {}
                }
                // Re-brighten any portion inside `new_c` that step 1 dimmed while clearing old HUD chrome.
                for &r in &prev_hud {
                    if let Some(overlap) = intersect_rect(r, new_c) {
                        copy_rect_bgra(dib_pixels, &state.backdrop_bgra, w, overlap);
                        dirty_rects.push(overlap);
                    }
                }
                if let Some(old_prev) = prev_preview_local
                    && let Some(overlap) = intersect_rect(old_prev, new_c)
                {
                    copy_rect_bgra(dib_pixels, &state.backdrop_bgra, w, overlap);
                    dirty_rects.push(overlap);
                }
            }

            // Render active drag preview strictly inside its tight local bounding box (< 0.2 MB).
            if let Some(ref op) = preview_op
                && let Some(drawn_rect) = render_live_preview_subregion(
                    dib_pixels,
                    w,
                    h,
                    new_c,
                    sel_origin_x,
                    sel_origin_y,
                    op,
                    coord_scale,
                    dpi_scale,
                )
            {
                dirty_rects.push(drawn_rect);
                next_preview_local = Some(drawn_rect);
            }
        }

        // 4. Draw selection/snap border, dimension badge, and resize handles.
        if let (Some(sel), Some(clear_r)) = (active_rect, cur_clear_local) {
            draw_selection_border_fast(
                dib_pixels,
                w,
                h,
                clear_r,
                state.palette.selection_border,
                dpi_scale,
                &mut next_hud_rects,
                &mut dirty_rects,
            );

            draw_dimension_badge_overlay(
                dib_pixels,
                w,
                h,
                state,
                sel,
                clear_r,
                dpi_scale,
                &mut texts,
                &mut next_hud_rects,
                &mut dirty_rects,
            );

            if phase_annotating
                && state.controller.pin_edit_id().is_none()
                && clear_r.width >= scale_i32(16, dpi_scale)
                && clear_r.height >= scale_i32(16, dpi_scale)
            {
                draw_resize_handles_overlay(
                    dib_pixels,
                    w,
                    h,
                    sel,
                    vb,
                    state.palette.selection_border,
                    dpi_scale,
                    &mut next_hud_rects,
                    &mut dirty_rects,
                );
            }
        }

        // 5. Floating 19-icon Fluent toolbar + secondary style bar + hover tooltip.
        if phase_annotating && let Some(layout) = state.controller.toolbar_layout() {
            draw_toolbar_overlay(
                dib_pixels,
                w,
                h,
                state,
                &layout,
                vb,
                dpi_scale,
                &mut next_hud_rects,
                &mut dirty_rects,
            );
            if layout.style_bar.is_some() {
                draw_style_bar_overlay(
                    dib_pixels,
                    w,
                    h,
                    state,
                    &layout,
                    vb,
                    dpi_scale,
                    &mut texts,
                    &mut next_hud_rects,
                    &mut dirty_rects,
                );
            }
            if let Some(hovered_action) = state.hovered_action
                && let Some(btn) = layout.buttons.iter().find(|b| b.action == hovered_action)
            {
                draw_button_tooltip_overlay(
                    dib_pixels,
                    w,
                    h,
                    btn,
                    &layout,
                    vb,
                    dpi_scale,
                    &mut texts,
                    &mut next_hud_rects,
                    &mut dirty_rects,
                );
            }
        }

        // 6. Zero-alloc PixPin magnifier loupe + #HEX inspector card during HoverSnap / DragSelecting.
        if matches!(
            state.controller.phase(),
            CapturePhase::HoverSnap | CapturePhase::DragSelecting
        ) {
            draw_loupe_hud_overlay(
                dib_pixels,
                w,
                h,
                state,
                vb,
                dpi_scale,
                &mut texts,
                &mut next_hud_rects,
                &mut dirty_rects,
            );
        }

        // 7. Top-center guidance banner when opened in Scroll Capture or Screen Record pick mode.
        let pick_mode = state.controller.pick_mode();
        if pick_mode != crate::state::OverlayPickMode::Capture {
            draw_pick_mode_banner_overlay(
                dib_pixels,
                w,
                h,
                pick_mode,
                state.controller.locale(),
                dpi_scale,
                &mut texts,
                &mut next_hud_rects,
                &mut dirty_rects,
            );
        }
    }

    // 8. Render crisp ClearType GDI text directly into persistent `dib.mem_dc` with cached HFONTs.
    render_pending_texts_cached(dib.mem_dc, &texts, &mut state.font_cache);

    // 9. Present only compact dirty strips (never merging 4 thin borders into a huge full-selection box).
    let mut blitted_pixels: u64 = 0;
    if full_repaint {
        unsafe {
            let _ = BitBlt(hdc, 0, 0, w as i32, h as i32, Some(dib.mem_dc), 0, 0, SRCCOPY);
        }
        blitted_pixels = (w as u64) * (h as u64);
    } else {
        if let Some(pr) = os_paint_rect {
            let os_rect = RectI32::new(
                pr.left,
                pr.top,
                (pr.right - pr.left).max(0),
                (pr.bottom - pr.top).max(0),
            );
            if let Some(clamped_os) = intersect_rect(os_rect, full_bounds) {
                dirty_rects.push(clamped_os);
            }
        }

        let merged = coalesce_dirty_rects(&dirty_rects, full_bounds);
        for r in merged {
            unsafe {
                let _ = BitBlt(
                    hdc,
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    Some(dib.mem_dc),
                    r.x,
                    r.y,
                    SRCCOPY,
                );
            }
            blitted_pixels = blitted_pixels.saturating_add((r.width as u64) * (r.height as u64));
        }
    }

    state.dib_surface = Some(dib);
    state.prev_clear_rect = cur_clear_local;
    state.prev_hud_rects = next_hud_rects;
    state.prev_ann_sig = cur_ann_sig;
    state.prev_preview_local = next_preview_local;
    state.last_blitted_pixels = blitted_pixels;
}

fn resolve_overlay_dpi_scale(state: &OverlayWindowState, active_rect: Option<RectI32>) -> f32 {
    if let Some(session) = state.session.as_ref() {
        let s = if matches!(
            state.controller.phase(),
            CapturePhase::HoverSnap | CapturePhase::DragSelecting
        ) {
            session.ui_scale_for_point(state.controller.cursor_pos())
        } else if let Some(sel) = active_rect {
            session.ui_scale_for_rect(&sel)
        } else {
            session.ui_scale_for_point(state.controller.cursor_pos())
        };
        (s as f32).clamp(1.0, 4.0)
    } else {
        state.controller.ui_scale().clamp(1.0, 4.0)
    }
}

fn ensure_committed_annotation_cache(
    state: &mut OverlayWindowState,
    sel: RectI32,
    dpi_scale: f32,
) -> Option<(RectI32, usize, u64, u32)> {
    let session = state.session.as_ref()?;
    let coord_scale = session.effective_scale_for_rect(&sel) as f32;
    let style_scale = dpi_scale;
    let style_bits = style_scale.to_bits();
    let doc = state.controller.doc();
    let doc_len = doc.len();
    let last_op_id = doc.ops().last().map_or(0, |op| op.id().0);
    let sig = (sel, doc_len, last_op_id, style_bits);

    let cache_valid = state.ann_cache.as_ref().is_some_and(|c| {
        c.sel == sel
            && c.doc_len == doc_len
            && c.last_op_id == last_op_id
            && c.style_scale_bits == style_bits
    });

    if !cache_valid {
        let cropped = session.crop_virtual_rect(&sel).ok()?;
        let rendered = if doc.is_empty() {
            cropped
        } else {
            render_annotated_with_scales(&cropped, doc, coord_scale, style_scale).ok()?
        };
        let rw = rendered.width();
        let rh = rendered.height();
        let src = rendered.pixels();
        let mut bgra = vec![0u8; src.len()];
        for (b_dst, spx) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0.iter())
        {
            b_dst[0] = spx[2];
            b_dst[1] = spx[1];
            b_dst[2] = spx[0];
            b_dst[3] = 255;
        }
        state.ann_cache = Some(CommittedAnnotationCache {
            sel,
            doc_len,
            last_op_id,
            style_scale_bits: style_bits,
            bgra,
            w: rw,
            h: rh,
        });
    }

    Some(sig)
}

fn restore_subrect_from_ann_cache(
    dib: &mut [u8],
    dib_w: u32,
    dib_h: u32,
    sel_ox: i32,
    sel_oy: i32,
    cache: &CommittedAnnotationCache,
    sub: RectI32,
) {
    let sel_w = cache.sel.width.max(1) as u32;
    let sel_h = cache.sel.height.max(1) as u32;
    let full = RectI32::new(0, 0, dib_w as i32, dib_h as i32);
    let Some(clamped) = intersect_rect(sub, full) else {
        return;
    };
    let sx_ratio = f64::from(cache.w) / f64::from(sel_w);
    let sy_ratio = f64::from(cache.h) / f64::from(sel_h);
    if cache.w == sel_w && cache.h == sel_h {
        let copy_px = clamped.width as usize;
        let row_bytes = copy_px * 4;
        let src_x0 = (clamped.x - sel_ox).clamp(0, cache.w.saturating_sub(1) as i32) as usize;
        if src_x0 + copy_px > cache.w as usize {
            return;
        }
        for y in clamped.y..clamped.bottom() {
            let sy = y - sel_oy;
            if sy < 0 || sy >= cache.h as i32 {
                continue;
            }
            let s_off = ((sy as usize) * (cache.w as usize) + src_x0) * 4;
            let d_off = ((y as usize) * (dib_w as usize) + (clamped.x as usize)) * 4;
            dib[d_off..d_off + row_bytes].copy_from_slice(&cache.bgra[s_off..s_off + row_bytes]);
        }
    } else {
        for y in clamped.y..clamped.bottom() {
            let sy = ((f64::from(y - sel_oy) * sy_ratio).floor() as i32)
                .clamp(0, cache.h.saturating_sub(1) as i32) as usize;
            let s_row = sy * (cache.w as usize) * 4;
            let d_row = (y as usize) * (dib_w as usize) * 4;
            for x in clamped.x..clamped.right() {
                let sx = ((f64::from(x - sel_ox) * sx_ratio).floor() as i32)
                    .clamp(0, cache.w.saturating_sub(1) as i32) as usize;
                let s_off = s_row + sx * 4;
                let d_off = d_row + (x as usize) * 4;
                dib[d_off..d_off + 4].copy_from_slice(&cache.bgra[s_off..s_off + 4]);
            }
        }
    }
}

fn preview_op_pad_px(op: &AnnotationOp, style_scale: f32) -> i32 {
    match op {
        AnnotationOp::Arrow { style, .. } => {
            ((style.stroke_width * style_scale * 4.5).max(16.0 * style_scale)).ceil() as i32 + 4
        }
        AnnotationOp::Highlighter { style, .. } => {
            (style.stroke_width * style_scale * 3.5).ceil() as i32 + 4
        }
        AnnotationOp::Blur { sigma, .. } => {
            ((sigma * style_scale * 2.5).ceil().min(32.0) as i32) + 4
        }
        AnnotationOp::StepBadge { radius, .. } => (radius * style_scale).ceil() as i32 + 6,
        AnnotationOp::Rect { style, .. }
        | AnnotationOp::Ellipse { style, .. }
        | AnnotationOp::Line { style, .. }
        | AnnotationOp::Freehand { style, .. } => {
            (style.stroke_width * style_scale).ceil() as i32 + 6
        }
        AnnotationOp::Mosaic { block_size, .. } => {
            ((*block_size as f32) * style_scale).ceil() as i32 + 4
        }
        AnnotationOp::Text { style, .. } => (style.font_size * style_scale).ceil() as i32 + 8,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_live_preview_subregion(
    dib: &mut [u8],
    dib_w: u32,
    dib_h: u32,
    clear_local: RectI32,
    sel_ox: i32,
    sel_oy: i32,
    op: &AnnotationOp,
    coord_scale: f32,
    style_scale: f32,
) -> Option<RectI32> {
    let raw_bb = op.bounding_box();
    let pad = preview_op_pad_px(op, style_scale);
    let local_bb = RectI32::new(
        sel_ox + raw_bb.x - pad,
        sel_oy + raw_bb.y - pad,
        raw_bb.width + pad * 2,
        raw_bb.height + pad * 2,
    );
    let clip = intersect_rect(local_bb, clear_local)?;
    if clip.width <= 0 || clip.height <= 0 {
        return None;
    }
    let rw = clip.width as u32;
    let rh = clip.height as u32;
    let byte_len = (rw as usize)
        .checked_mul(rh as usize)
        .and_then(|n| n.checked_mul(4))?;
    let mut sub_rgba = vec![0u8; byte_len];

    // Extract current DIB pixels (bright backdrop + committed annotations) for this tiny subrect.
    let stride = dib_w as usize;
    let x0 = clip.x as usize;
    let row_px = rw as usize;
    for y in 0..rh {
        let dy = (clip.y as usize) + (y as usize);
        if dy >= dib_h as usize {
            break;
        }
        let s_off = (dy * stride + x0) * 4;
        let d_off = (y as usize) * row_px * 4;
        let s_row = &dib[s_off..s_off + row_px * 4];
        let d_row = &mut sub_rgba[d_off..d_off + row_px * 4];
        for (dpx, spx) in d_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(s_row.as_chunks::<4>().0.iter())
        {
            dpx[0] = spx[2];
            dpx[1] = spx[1];
            dpx[2] = spx[0];
            dpx[3] = 255;
        }
    }

    let mut shifted = op.clone();
    shifted.translate(-(clip.x - sel_ox), -(clip.y - sel_oy));
    if let Some(mut pm) = PixmapMut::from_bytes(&mut sub_rgba, rw, rh) {
        render_op_onto_pixmap(&mut pm, &shifted, coord_scale, style_scale);
    }

    // Write back only this tiny subrect (swizzle RGBA -> BGRA) into `dib`.
    for y in 0..rh {
        let dy = (clip.y as usize) + (y as usize);
        if dy >= dib_h as usize {
            break;
        }
        let d_off = (dy * stride + x0) * 4;
        let s_off = (y as usize) * row_px * 4;
        let s_row = &sub_rgba[s_off..s_off + row_px * 4];
        let d_row = &mut dib[d_off..d_off + row_px * 4];
        for (dpx, spx) in d_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(s_row.as_chunks::<4>().0.iter())
        {
            dpx[0] = spx[2];
            dpx[1] = spx[1];
            dpx[2] = spx[0];
            dpx[3] = 255;
        }
    }

    Some(clip)
}

#[allow(clippy::too_many_arguments)]
fn draw_selection_border_fast(
    dib: &mut [u8],
    w: u32,
    h: u32,
    sel: RectI32,
    border_col: ColorRgba,
    dpi_scale: f32,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    if sel.width <= 0 || sel.height <= 0 {
        return;
    }
    let full = RectI32::new(0, 0, w as i32, h as i32);
    let outer_t = ((dpi_scale * 0.75).round() as i32).clamp(1, 2);
    let inner_t = ((dpi_scale * 1.5).round() as i32).clamp(2, 4);
    let total_t = outer_t + inner_t;

    // 4 thin border strips (never marking the interior of a large selection dirty).
    let strips = [
        // Top
        RectI32::new(sel.x - outer_t, sel.y - outer_t, sel.width + outer_t * 2, total_t),
        // Bottom
        RectI32::new(
            sel.x - outer_t,
            sel.bottom() - inner_t,
            sel.width + outer_t * 2,
            total_t,
        ),
        // Left
        RectI32::new(sel.x - outer_t, sel.y, total_t, sel.height),
        // Right
        RectI32::new(sel.right() - inner_t, sel.y, total_t, sel.height),
    ];

    // Subtle luminous outer contrast hairline so the border never looks dark or heavy on dimmed scrims.
    let halo_strips = [
        RectI32::new(sel.x - outer_t, sel.y - outer_t, sel.width + outer_t * 2, outer_t),
        RectI32::new(sel.x - outer_t, sel.bottom(), sel.width + outer_t * 2, outer_t),
        RectI32::new(sel.x - outer_t, sel.y, outer_t, sel.height),
        RectI32::new(sel.right(), sel.y, outer_t, sel.height),
    ];
    for r in halo_strips {
        if let Some(c) = intersect_rect(r, full) {
            blend_solid_rect_bgra(dib, w, c, [255, 255, 255], 88);
        }
    }

    // Crisp opaque accent border.
    let accent_strips = [
        RectI32::new(sel.x, sel.y, sel.width, inner_t),
        RectI32::new(sel.x, sel.bottom() - inner_t, sel.width, inner_t),
        RectI32::new(sel.x, sel.y, inner_t, sel.height),
        RectI32::new(sel.right() - inner_t, sel.y, inner_t, sel.height),
    ];
    let bgra = [border_col.b, border_col.g, border_col.r, 255];
    for r in accent_strips {
        if let Some(c) = intersect_rect(r, full) {
            fill_opaque_rect_bgra(dib, w, c, bgra);
        }
    }

    for r in strips {
        if let Some(c) = intersect_rect(expand_rect(r, 1), full) {
            next_hud.push(c);
            dirty.push(c);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_resize_handles_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    sel: RectI32,
    vb: RectI32,
    border_col: ColorRgba,
    dpi_scale: f32,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let full = RectI32::new(0, 0, w as i32, h as i32);
    let pad = scale_i32(7, dpi_scale);
    let side = (pad * 2 + 1) as u32;
    let Some(mut pm) = Pixmap::new(side, side) else {
        return;
    };
    let c = (pad as f32) + 0.5;
    let mut view = pm.as_mut();
    fill_circle(
        &mut view,
        c,
        c,
        scale_f32(4.5, dpi_scale),
        Color::from_rgba8(0, 0, 0, 56),
    );
    fill_circle(&mut view, c, c, scale_f32(3.75, dpi_scale), Color::WHITE);
    stroke_circle(
        &mut view,
        c,
        c,
        scale_f32(3.75, dpi_scale),
        scale_f32(1.5, dpi_scale).max(1.0),
        to_skia_color(border_col),
    );

    for (_, center) in resize_handle_centers(sel) {
        let lx = (center.x - vb.x) - pad;
        let ly = (center.y - vb.y) - pad;
        let rect = RectI32::new(lx, ly, side as i32, side as i32);
        if let Some(clamped) = intersect_rect(rect, full) {
            blend_pixmap_into_dib(dib, w, h, lx, ly, pm.data(), side, side);
            next_hud.push(clamped);
            dirty.push(clamped);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dimension_badge_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    state: &OverlayWindowState,
    sel: RectI32,
    clear_r: RectI32,
    dpi_scale: f32,
    texts: &mut Vec<PendingText>,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let scale = state
        .session
        .as_ref()
        .map_or(1.0, |s| s.effective_scale_for_rect(&sel));
    let px_w = (f64::from(sel.width) * scale).round().max(1.0) as i32;
    let px_h = (f64::from(sel.height) * scale).round().max(1.0) as i32;
    let mut text = format!("{px_w} x {px_h}");
    if *state.controller.phase() == CapturePhase::HoverSnap
        && let Some(snap) = state.controller.hover_snap()
    {
        let label = if !snap.app_name.is_empty() {
            snap.app_name.as_str()
        } else {
            snap.title.as_str()
        };
        let stack_len = state.controller.snap_stack_len();
        if state.controller.is_window_only_snap() && !label.is_empty() {
            let tag = match state.controller.locale() {
                UiLocale::ZhCn => "\u{7a97}\u{53e3}",
                UiLocale::En => "Window",
            };
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} {tag}");
        } else if !label.is_empty() && stack_len > 1 {
            let idx = state.controller.snap_stack_index() + 1;
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h} \u{00B7} Tab {idx}/{stack_len}");
        } else if !label.is_empty() {
            text = format!("{label} \u{00B7} {px_w} \u{00D7} {px_h}");
        }
    }

    let font_px = scale_i32(13, dpi_scale);
    let pad_x = scale_i32(18, dpi_scale);
    let badge_w = (estimate_text_width(&text, font_px) + pad_x).min((w as i32 - scale_i32(16, dpi_scale)).max(80));
    let badge_h = scale_i32(22, dpi_scale);
    let margin = scale_i32(6, dpi_scale);
    let gap = scale_i32(8, dpi_scale);
    let bx = clear_r.x.clamp(margin, (w as i32 - badge_w - margin).max(margin));
    let by = if clear_r.y >= badge_h + gap {
        clear_r.y - badge_h - margin
    } else {
        (clear_r.y + gap).min((h as i32 - badge_h - margin).max(margin))
    };

    let Some(mut pm) = Pixmap::new(badge_w as u32, badge_h as u32) else {
        return;
    };
    let mut view = pm.as_mut();
    let rad = scale_f32(4.0, dpi_scale);
    fill_rounded_rect(
        &mut view,
        0.0,
        0.0,
        badge_w as f32,
        badge_h as f32,
        rad,
        Color::from_rgba8(20, 22, 26, 228),
    );
    let stroke_w = scale_f32(1.0, dpi_scale).max(1.0);
    stroke_rounded_rect(
        &mut view,
        stroke_w * 0.5,
        stroke_w * 0.5,
        (badge_w as f32 - stroke_w).max(1.0),
        (badge_h as f32 - stroke_w).max(1.0),
        rad,
        stroke_w,
        Color::from_rgba8(255, 255, 255, 42),
    );

    blend_pixmap_into_dib(dib, w, h, bx, by, pm.data(), badge_w as u32, badge_h as u32);
    let rect = RectI32::new(bx, by, badge_w, badge_h);
    texts.push(PendingText {
        text,
        rect,
        color: ColorRgba::rgba(0xF5, 0xF7, 0xFA, 0xFF),
        font_px,
        semibold: true,
        centered: true,
    });
    if let Some(c) = intersect_rect(expand_rect(rect, 1), RectI32::new(0, 0, w as i32, h as i32)) {
        next_hud.push(c);
        dirty.push(c);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toolbar_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    state: &OverlayWindowState,
    layout: &ToolbarLayout,
    vb: RectI32,
    dpi_scale: f32,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let bx = layout.main_bar.x - vb.x;
    let by = layout.main_bar.y - vb.y;
    let bw = layout.main_bar.width.max(1);
    let bh = layout.main_bar.height.max(1);
    let shadow_pad = scale_i32(4, dpi_scale);
    let pm_w = (bw + shadow_pad * 2) as u32;
    let pm_h = (bh + shadow_pad * 2) as u32;
    let Some(mut pm) = Pixmap::new(pm_w, pm_h) else {
        return;
    };
    let mut view = pm.as_mut();
    let ox = shadow_pad as f32;
    let oy = shadow_pad as f32;
    let bw_f = bw as f32;
    let bh_f = bh as f32;
    let radius = scale_f32(state.palette.container_radius.min(8) as f32, dpi_scale);
    let border_w = scale_f32(1.0, dpi_scale).max(1.0);

    // Elevation shadow + Fluent surface + hairline border + Win11 directional bottom stroke.
    fill_rounded_rect(
        &mut view,
        ox,
        oy + scale_f32(2.0, dpi_scale),
        bw_f,
        bh_f,
        radius,
        Color::from_rgba8(0, 0, 0, 72),
    );
    fill_rounded_rect(
        &mut view,
        ox,
        oy,
        bw_f,
        bh_f,
        radius,
        to_skia_color_alpha(state.palette.surface, 244),
    );
    stroke_rounded_rect(
        &mut view,
        ox + border_w * 0.5,
        oy + border_w * 0.5,
        (bw_f - border_w).max(1.0),
        (bh_f - border_w).max(1.0),
        radius,
        border_w,
        to_skia_color(state.palette.border),
    );
    fill_rect_color(
        &mut view,
        ox + radius,
        oy + bh_f - border_w,
        (bw_f - radius * 2.0).max(1.0),
        border_w,
        to_skia_color(state.palette.bottom_stroke),
    );

    let btn_r = scale_f32(state.palette.control_radius as f32, dpi_scale);
    for (idx, btn) in layout.buttons.iter().enumerate() {
        let rx = ox + (btn.rect.x - layout.main_bar.x) as f32;
        let ry = oy + (btn.rect.y - layout.main_bar.y) as f32;
        let rw = btn.rect.width as f32;
        let rh = btn.rect.height as f32;

        if idx == 10 || idx == 12 {
            let sep_x = rx - scale_f32(5.0, dpi_scale);
            let sep_inset = scale_f32(9.0, dpi_scale);
            fill_rect_color(
                &mut view,
                sep_x,
                oy + sep_inset,
                border_w,
                (bh_f - sep_inset * 2.0).max(4.0),
                to_skia_color_alpha(state.palette.border, 150),
            );
        }

        let hovered = state.hovered_action == Some(btn.action);
        let icon_color = if btn.primary {
            let fill = if hovered {
                Color::from_rgba8(0x05, 0x96, 0x69, 255)
            } else {
                Color::from_rgba8(0x10, 0xB9, 0x81, 255)
            };
            fill_rounded_rect(&mut view, rx, ry, rw, rh, btn_r, fill);
            Color::WHITE
        } else if btn.active {
            fill_rounded_rect(
                &mut view,
                rx,
                ry,
                rw,
                rh,
                btn_r,
                to_skia_color(state.palette.accent),
            );
            to_skia_color(state.palette.on_accent)
        } else if hovered && btn.enabled {
            let fill = if btn.action == ToolbarAction::Cancel {
                to_skia_color_alpha(state.palette.danger, 48)
            } else {
                to_skia_color(state.palette.surface_hover)
            };
            fill_rounded_rect(&mut view, rx, ry, rw, rh, btn_r, fill);
            if btn.action == ToolbarAction::Cancel {
                to_skia_color(state.palette.danger)
            } else {
                to_skia_color(state.palette.ink)
            }
        } else if !btn.enabled {
            to_skia_color_alpha(state.palette.muted, 115)
        } else if btn.action == ToolbarAction::Record {
            to_skia_color(state.palette.danger)
        } else {
            to_skia_color(state.palette.ink)
        };

        draw_toolbar_icon(
            &mut view,
            btn.action,
            rx + rw * 0.5,
            ry + rh * 0.5,
            dpi_scale,
            icon_color,
        );
    }

    let dx = bx - shadow_pad;
    let dy = by - shadow_pad;
    blend_pixmap_into_dib(dib, w, h, dx, dy, pm.data(), pm_w, pm_h);
    if let Some(c) = intersect_rect(
        RectI32::new(dx, dy, pm_w as i32, pm_h as i32),
        RectI32::new(0, 0, w as i32, h as i32),
    ) {
        next_hud.push(c);
        dirty.push(c);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_style_bar_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    state: &OverlayWindowState,
    layout: &ToolbarLayout,
    vb: RectI32,
    dpi_scale: f32,
    texts: &mut Vec<PendingText>,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let Some(bar) = layout.style_bar else {
        return;
    };
    let bx = bar.x - vb.x;
    let by = bar.y - vb.y;
    let bw = bar.width.max(1);
    let bh = bar.height.max(1);
    let shadow_pad = scale_i32(4, dpi_scale);
    let pm_w = (bw + shadow_pad * 2) as u32;
    let pm_h = (bh + shadow_pad * 2) as u32;
    let Some(mut pm) = Pixmap::new(pm_w, pm_h) else {
        return;
    };
    let mut view = pm.as_mut();
    let ox = shadow_pad as f32;
    let oy = shadow_pad as f32;
    let bw_f = bw as f32;
    let bh_f = bh as f32;
    let radius = scale_f32(state.palette.control_radius.max(4) as f32, dpi_scale);
    let border_w = scale_f32(1.0, dpi_scale).max(1.0);

    fill_rounded_rect(
        &mut view,
        ox,
        oy + scale_f32(2.0, dpi_scale),
        bw_f,
        bh_f,
        radius,
        Color::from_rgba8(0, 0, 0, 64),
    );
    fill_rounded_rect(
        &mut view,
        ox,
        oy,
        bw_f,
        bh_f,
        radius,
        to_skia_color_alpha(state.palette.surface, 244),
    );
    stroke_rounded_rect(
        &mut view,
        ox + border_w * 0.5,
        oy + border_w * 0.5,
        (bw_f - border_w).max(1.0),
        (bh_f - border_w).max(1.0),
        radius,
        border_w,
        to_skia_color(state.palette.border),
    );

    let style = state.controller.tool_style();
    let chip_rad = scale_f32(4.0, dpi_scale);
    for (idx, (rect, opt)) in layout.style_swatches.iter().enumerate() {
        let rx = ox + (rect.x - bar.x) as f32;
        let ry = oy + (rect.y - bar.y) as f32;
        let rw = rect.width as f32;
        let rh = rect.height as f32;
        let hovered = state.hovered_style_index == Some(idx);

        match *opt {
            StyleOption::StrokeWidth(width) => {
                let selected = (style.stroke_width - width).abs() < 0.8;
                if selected {
                    fill_rounded_rect(
                        &mut view,
                        rx,
                        ry,
                        rw,
                        rh,
                        chip_rad,
                        to_skia_color_alpha(state.palette.accent, 58),
                    );
                } else if hovered {
                    fill_rounded_rect(
                        &mut view,
                        rx,
                        ry,
                        rw,
                        rh,
                        chip_rad,
                        to_skia_color(state.palette.surface_hover),
                    );
                }
                let r = scale_f32((width * 0.72 + 1.4).clamp(2.2, 6.2), dpi_scale);
                let dot_color = if selected {
                    to_skia_color(state.palette.accent)
                } else {
                    to_skia_color(state.palette.ink)
                };
                fill_circle(&mut view, rx + rw * 0.5, ry + rh * 0.5, r, dot_color);
            }
            StyleOption::Color(col) => {
                let selected = style.color == col;
                let cx = rx + rw * 0.5;
                let cy = ry + rh * 0.5;
                if selected {
                    stroke_circle(
                        &mut view,
                        cx,
                        cy,
                        rw * 0.5 - border_w * 0.5,
                        scale_f32(1.8, dpi_scale).max(1.5),
                        to_skia_color(state.palette.accent),
                    );
                }
                let swatch_r = if selected {
                    (rw * 0.5 - scale_f32(3.0, dpi_scale)).max(2.0)
                } else {
                    (rw * 0.5 - scale_f32(2.0, dpi_scale)).max(2.0)
                };
                fill_circle(&mut view, cx, cy, swatch_r, to_skia_color(col));
                let luma = 0.299 * f32::from(col.r)
                    + 0.587 * f32::from(col.g)
                    + 0.114 * f32::from(col.b);
                if luma < 60.0 {
                    stroke_circle(
                        &mut view,
                        cx,
                        cy,
                        swatch_r,
                        border_w,
                        Color::from_rgba8(255, 255, 255, 140),
                    );
                }
            }
            StyleOption::MosaicBlockSize(block) => {
                let selected = style.mosaic_block_size == block;
                draw_style_chip(
                    &mut view,
                    rx,
                    ry,
                    rw,
                    rh,
                    RectI32::new(rect.x - vb.x, rect.y - vb.y, rect.width, rect.height),
                    &format!("{block}"),
                    selected,
                    hovered,
                    dpi_scale,
                    &state.palette,
                    texts,
                );
            }
            StyleOption::BlurSigma(sigma) => {
                let selected = (style.blur_sigma - sigma).abs() < 0.6;
                draw_style_chip(
                    &mut view,
                    rx,
                    ry,
                    rw,
                    rh,
                    RectI32::new(rect.x - vb.x, rect.y - vb.y, rect.width, rect.height),
                    &format!("{}", sigma.round() as i32),
                    selected,
                    hovered,
                    dpi_scale,
                    &state.palette,
                    texts,
                );
            }
        }
    }

    let dx = bx - shadow_pad;
    let dy = by - shadow_pad;
    blend_pixmap_into_dib(dib, w, h, dx, dy, pm.data(), pm_w, pm_h);
    if let Some(c) = intersect_rect(
        RectI32::new(dx, dy, pm_w as i32, pm_h as i32),
        RectI32::new(0, 0, w as i32, h as i32),
    ) {
        next_hud.push(c);
        dirty.push(c);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_style_chip(
    pixmap: &mut PixmapMut<'_>,
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
    screen_rect: RectI32,
    label: &str,
    selected: bool,
    hovered: bool,
    dpi_scale: f32,
    palette: &HudPalette,
    texts: &mut Vec<PendingText>,
) {
    let rad = scale_f32(4.0, dpi_scale);
    let border_w = scale_f32(1.0, dpi_scale).max(1.0);
    let fg = if selected {
        fill_rounded_rect(pixmap, rx, ry, rw, rh, rad, to_skia_color(palette.accent));
        palette.on_accent
    } else if hovered {
        fill_rounded_rect(
            pixmap,
            rx,
            ry,
            rw,
            rh,
            rad,
            to_skia_color(palette.surface_hover),
        );
        palette.ink
    } else {
        stroke_rounded_rect(
            pixmap,
            rx + border_w * 0.5,
            ry + border_w * 0.5,
            (rw - border_w).max(1.0),
            (rh - border_w).max(1.0),
            rad,
            border_w,
            to_skia_color_alpha(palette.border, 110),
        );
        palette.ink
    };
    texts.push(PendingText {
        text: label.to_string(),
        rect: screen_rect,
        color: fg,
        font_px: scale_i32(12, dpi_scale),
        semibold: true,
        centered: true,
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_button_tooltip_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    btn: &ToolbarButton,
    layout: &ToolbarLayout,
    vb: RectI32,
    dpi_scale: f32,
    texts: &mut Vec<PendingText>,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let text = if btn.shortcut.is_empty() {
        btn.label.clone()
    } else {
        format!("{} ({})", btn.label, btn.shortcut)
    };
    let font_px = scale_i32(12, dpi_scale);
    let tip_w = estimate_text_width(&text, font_px) + scale_i32(16, dpi_scale);
    let tip_h = scale_i32(22, dpi_scale);
    let margin = scale_i32(8, dpi_scale);
    let gap = scale_i32(6, dpi_scale);
    let cx = btn.rect.x - vb.x + btn.rect.width / 2;
    let tx = (cx - tip_w / 2).clamp(margin, (w as i32 - tip_w - margin).max(margin));
    let bar_top = layout.main_bar.y - vb.y;
    let bar_bot = bar_top + layout.main_bar.height;
    let ty = match layout.placement {
        ToolbarPlacement::BelowSelection => (bar_top - tip_h - gap).max(margin),
        ToolbarPlacement::AboveSelection | ToolbarPlacement::InsideBottomRight => {
            if bar_bot + tip_h + gap <= h as i32 - margin {
                bar_bot + gap
            } else {
                (bar_top - tip_h - gap).max(margin)
            }
        }
    };

    let Some(mut pm) = Pixmap::new(tip_w as u32, tip_h as u32) else {
        return;
    };
    let mut view = pm.as_mut();
    fill_rounded_rect(
        &mut view,
        0.0,
        0.0,
        tip_w as f32,
        tip_h as f32,
        scale_f32(4.0, dpi_scale),
        Color::from_rgba8(20, 22, 26, 232),
    );
    blend_pixmap_into_dib(dib, w, h, tx, ty, pm.data(), tip_w as u32, tip_h as u32);
    let rect = RectI32::new(tx, ty, tip_w, tip_h);
    texts.push(PendingText {
        text,
        rect,
        color: ColorRgba::rgba(0xF5, 0xF7, 0xFA, 0xFF),
        font_px,
        semibold: false,
        centered: true,
    });
    if let Some(c) = intersect_rect(expand_rect(rect, 1), RectI32::new(0, 0, w as i32, h as i32)) {
        next_hud.push(c);
        dirty.push(c);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_loupe_hud_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    state: &OverlayWindowState,
    vb: RectI32,
    dpi_scale: f32,
    texts: &mut Vec<PendingText>,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let pt = state.controller.cursor_pos();
    let Some(frame) = state.session.as_ref().and_then(|s| s.frame_at_point(pt)) else {
        return;
    };
    let px_x = ((f64::from(pt.x - frame.display.bounds.x) * frame.effective_scale_x()).round()
        as i32)
        .max(0);
    let px_y = ((f64::from(pt.y - frame.display.bounds.y) * frame.effective_scale_y()).round()
        as i32)
        .max(0);
    let sample = MagnifierSampler::sample(&frame.buffer, PointI32::new(px_x, px_y), 11);
    let grid = sample.grid_size as i32;
    let cell = scale_i32(11, dpi_scale);
    let grid_px = grid * cell;
    let footer_h = scale_i32(38, dpi_scale);
    let card_w = grid_px;
    let card_h = grid_px + footer_h;
    let offset = scale_i32(22, dpi_scale);
    let margin = scale_i32(8, dpi_scale);

    let cursor_x = pt.x - vb.x;
    let cursor_y = pt.y - vb.y;
    let lx = if cursor_x + offset + card_w <= w as i32 - margin {
        cursor_x + offset
    } else {
        (cursor_x - offset - card_w).max(margin)
    };
    let ly = if cursor_y + offset + card_h <= h as i32 - margin {
        cursor_y + offset
    } else {
        (cursor_y - offset - card_h).max(margin)
    };

    let full = RectI32::new(0, 0, w as i32, h as i32);
    let shadow_pad = scale_i32(3, dpi_scale);
    let border_t = scale_i32(1, dpi_scale);

    // Subtle elevation drop shadow (direct BGRA blend, zero heap allocation).
    if let Some(sh) = intersect_rect(
        RectI32::new(lx, ly + shadow_pad, card_w, card_h),
        full,
    ) {
        blend_solid_rect_bgra(dib, w, sh, [0, 0, 0], 68);
    }

    // Magnified 11x11 pixel cells written directly into `dib` (~30x faster than 121 tiny-skia paths).
    for row in 0..grid {
        let cy = ly + row * cell;
        for col in 0..grid {
            let idx = (row * grid + col) as usize;
            let px = sample.pixels[idx];
            if let Some(c) = intersect_rect(RectI32::new(lx + col * cell, cy, cell, cell), full) {
                fill_opaque_rect_bgra(dib, w, c, [px.b, px.g, px.r, 255]);
            }
        }
    }

    // Center crosshair translucent sky-blue bands + crisp center pixel highlight box.
    let mid = grid / 2;
    let h_band = RectI32::new(lx, ly + mid * cell, grid_px, cell);
    let v_band = RectI32::new(lx + mid * cell, ly, cell, grid_px);
    if let Some(c) = intersect_rect(h_band, full) {
        blend_solid_rect_bgra(dib, w, c, [255, 205, 96], 110);
    }
    if let Some(c) = intersect_rect(v_band, full) {
        blend_solid_rect_bgra(dib, w, c, [255, 205, 96], 110);
    }
    let center_box = RectI32::new(lx + mid * cell, ly + mid * cell, cell, cell);
    let box_t = scale_i32(2, dpi_scale);
    draw_rect_border_opaque_bgra(dib, w, full, center_box, box_t, [255, 205, 96, 255]);

    // Dark Fluent footer bar (#181A1E) + swatch box.
    let fy = ly + grid_px;
    if let Some(footer_c) = intersect_rect(RectI32::new(lx, fy, card_w, footer_h), full) {
        fill_opaque_rect_bgra(dib, w, footer_c, [30, 26, 24, 255]);
    }
    let center = sample.center_color;
    let sw_sz = scale_i32(10, dpi_scale);
    let sw_rect = RectI32::new(lx + scale_i32(8, dpi_scale), fy + scale_i32(6, dpi_scale), sw_sz, sw_sz);
    if let Some(c) = intersect_rect(sw_rect, full) {
        fill_opaque_rect_bgra(dib, w, c, [center.b, center.g, center.r, 255]);
    }
    draw_rect_border_blend_bgra(dib, w, full, sw_rect, border_t, [255, 255, 255], 150);

    // Crisp dual-contrast outer border so the loupe boundary remains unmistakable on both pure-white
    // documents and dark terminals.
    let card_rect = RectI32::new(lx, ly, card_w, card_h);
    draw_rect_border_blend_bgra(dib, w, full, card_rect, border_t, [30, 22, 18], 195);
    let inner_rect = RectI32::new(
        lx + border_t,
        ly + border_t,
        (card_w - border_t * 2).max(1),
        (card_h - border_t * 2).max(1),
    );
    draw_rect_border_blend_bgra(dib, w, full, inner_rect, border_t, [255, 255, 255], 76);

    texts.push(PendingText {
        text: MagnifierSampler::format_hex(center),
        rect: RectI32::new(
            lx + scale_i32(23, dpi_scale),
            fy + scale_i32(3, dpi_scale),
            (card_w - scale_i32(28, dpi_scale)).max(24),
            scale_i32(16, dpi_scale),
        ),
        color: ColorRgba::rgba(0xF8, 0xFA, 0xFC, 0xFF),
        font_px: scale_i32(12, dpi_scale),
        semibold: true,
        centered: false,
    });
    let hint = hud_labels(state.controller.locale()).hint_copy_color.as_str();
    texts.push(PendingText {
        text: hint.to_string(),
        rect: RectI32::new(
            lx + scale_i32(8, dpi_scale),
            fy + scale_i32(19, dpi_scale),
            (card_w - scale_i32(14, dpi_scale)).max(24),
            scale_i32(15, dpi_scale),
        ),
        color: ColorRgba::rgba(0xB4, 0xBC, 0xC8, 0xFF),
        font_px: scale_i32(11, dpi_scale),
        semibold: false,
        centered: false,
    });

    if let Some(c) = intersect_rect(
        RectI32::new(lx, ly, card_w, card_h + shadow_pad),
        full,
    ) {
        next_hud.push(c);
        dirty.push(c);
    }
}

fn draw_rect_border_opaque_bgra(
    dib: &mut [u8],
    stride_w: u32,
    full: RectI32,
    r: RectI32,
    t: i32,
    bgra: [u8; 4],
) {
    let strips = [
        RectI32::new(r.x, r.y, r.width, t),
        RectI32::new(r.x, r.bottom() - t, r.width, t),
        RectI32::new(r.x, r.y, t, r.height),
        RectI32::new(r.right() - t, r.y, t, r.height),
    ];
    for s in strips {
        if let Some(c) = intersect_rect(s, full) {
            fill_opaque_rect_bgra(dib, stride_w, c, bgra);
        }
    }
}

fn draw_rect_border_blend_bgra(
    dib: &mut [u8],
    stride_w: u32,
    full: RectI32,
    r: RectI32,
    t: i32,
    bgr: [u8; 3],
    alpha: u8,
) {
    let strips = [
        RectI32::new(r.x, r.y, r.width, t),
        RectI32::new(r.x, r.bottom() - t, r.width, t),
        RectI32::new(r.x, r.y + t, t, (r.height - t * 2).max(0)),
        RectI32::new(r.right() - t, r.y + t, t, (r.height - t * 2).max(0)),
    ];
    for s in strips {
        if let Some(c) = intersect_rect(s, full) {
            blend_solid_rect_bgra(dib, stride_w, c, bgr, alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pick_mode_banner_overlay(
    dib: &mut [u8],
    w: u32,
    h: u32,
    pick_mode: crate::state::OverlayPickMode,
    locale: UiLocale,
    dpi_scale: f32,
    texts: &mut Vec<PendingText>,
    next_hud: &mut Vec<RectI32>,
    dirty: &mut Vec<RectI32>,
) {
    let is_record = pick_mode == crate::state::OverlayPickMode::Record;
    let text = match (is_record, locale) {
        (true, UiLocale::ZhCn) => {
            "\u{533a}\u{57df}\u{5f55}\u{5c4f}\u{ff1a}\u{70b9}\u{51fb}\u{7a97}\u{53e3}\u{6216}\u{62d6}\u{62fd}\u{6846}\u{9009}\u{533a}\u{57df} \u{00B7} F \u{952e}\u{5f55}\u{5168}\u{5c4f} \u{00B7} Esc \u{53d6}\u{6d88}"
        }
        (true, UiLocale::En) => {
            "Screen Record: Click a window or drag a region \u{00B7} F full screen \u{00B7} Esc cancel"
        }
        (false, UiLocale::ZhCn) => {
            "\u{6eda}\u{52a8}\u{957f}\u{622a}\u{56fe}\u{ff1a}\u{70b9}\u{51fb}\u{7a97}\u{53e3}\u{6216}\u{62d6}\u{62fd}\u{6846}\u{9009}\u{533a}\u{57df} \u{00B7} Tab/Space \u{5207}\u{6362}\u{5c42}\u{7ea7} \u{00B7} Esc \u{53d6}\u{6d88}"
        }
        (false, UiLocale::En) => {
            "Scroll Capture: Click a window or drag a region \u{00B7} Tab/Space cycle \u{00B7} Esc cancel"
        }
    };
    let (bg_col, border_col, dot_col, text_col) = if is_record {
        (
            Color::from_rgba8(28, 16, 18, 234),
            Color::from_rgba8(239, 68, 68, 235),
            Color::from_rgba8(239, 68, 68, 255),
            ColorRgba::rgba(0xFE, 0xF2, 0xF2, 0xFF),
        )
    } else {
        (
            Color::from_rgba8(14, 24, 22, 232),
            Color::from_rgba8(16, 185, 129, 230),
            Color::from_rgba8(16, 185, 129, 255),
            ColorRgba::rgba(0xF0, 0xFD, 0xF4, 0xFF),
        )
    };
    let font_px = scale_i32(13, dpi_scale);
    let bw = (estimate_text_width(text, font_px) + scale_i32(34, dpi_scale))
        .min((w as i32 - scale_i32(32, dpi_scale)).max(scale_i32(240, dpi_scale)));
    let bh = scale_i32(30, dpi_scale);
    let bx = ((w as i32 - bw) / 2).max(scale_i32(12, dpi_scale));
    let by = scale_i32(18, dpi_scale);

    let Some(mut pm) = Pixmap::new(bw as u32, bh as u32) else {
        return;
    };
    let mut view = pm.as_mut();
    let rad = scale_f32(8.0, dpi_scale);
    let border_w = scale_f32(1.2, dpi_scale).max(1.0);
    fill_rounded_rect(&mut view, 0.0, 0.0, bw as f32, bh as f32, rad, bg_col);
    stroke_rounded_rect(
        &mut view,
        border_w * 0.5,
        border_w * 0.5,
        (bw as f32 - border_w).max(1.0),
        (bh as f32 - border_w).max(1.0),
        rad,
        border_w,
        border_col,
    );
    fill_circle(
        &mut view,
        scale_f32(14.0, dpi_scale),
        (bh as f32) * 0.5,
        scale_f32(4.0, dpi_scale),
        dot_col,
    );

    blend_pixmap_into_dib(dib, w, h, bx, by, pm.data(), bw as u32, bh as u32);
    texts.push(PendingText {
        text: text.to_string(),
        rect: RectI32::new(
            bx + scale_i32(24, dpi_scale),
            by,
            (bw - scale_i32(30, dpi_scale)).max(40),
            bh,
        ),
        color: text_col,
        font_px,
        semibold: true,
        centered: false,
    });
    if let Some(c) = intersect_rect(
        expand_rect(RectI32::new(bx, by, bw, bh), 1),
        RectI32::new(0, 0, w as i32, h as i32),
    ) {
        next_hud.push(c);
        dirty.push(c);
    }
}

fn build_live_preview_op(controller: &CaptureController) -> Option<AnnotationOp> {
    let pts = controller.drawing_points();
    if pts.is_empty() {
        return None;
    }
    let first = *pts.first()?;
    let last = *pts.last()?;
    let bounds = RectI32::from_points(first, last);
    let style = controller.tool_style().clone();
    let id = AnnotationId(u64::MAX);

    match controller.active_tool() {
        AnnotationTool::Rect if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Rect { id, bounds, style })
        }
        AnnotationTool::Ellipse if bounds.width >= 2 && bounds.height >= 2 => {
            Some(AnnotationOp::Ellipse { id, bounds, style })
        }
        AnnotationTool::Arrow if first != last => Some(AnnotationOp::Arrow {
            id,
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Line if first != last => Some(AnnotationOp::Line {
            id,
            start: PointF32::new(first.x as f32, first.y as f32),
            end: PointF32::new(last.x as f32, last.y as f32),
            style,
        }),
        AnnotationTool::Freehand if pts.len() >= 2 => Some(AnnotationOp::Freehand {
            id,
            points: pts.iter().map(|p| PointF32::new(p.x as f32, p.y as f32)).collect(),
            style,
        }),
        AnnotationTool::Highlighter if pts.len() >= 2 => {
            let mut hl = style;
            hl.opacity = 0.45;
            hl.stroke_width = (hl.stroke_width * 4.0).max(14.0);
            Some(AnnotationOp::Highlighter {
                id,
                points: pts.iter().map(|p| PointF32::new(p.x as f32, p.y as f32)).collect(),
                style: hl,
            })
        }
        AnnotationTool::Mosaic if bounds.width >= 4 && bounds.height >= 4 => {
            Some(AnnotationOp::Mosaic {
                id,
                bounds,
                block_size: style.mosaic_block_size,
            })
        }
        AnnotationTool::Blur if bounds.width >= 4 && bounds.height >= 4 => {
            Some(AnnotationOp::Blur {
                id,
                bounds,
                sigma: style.blur_sigma,
            })
        }
        _ => None,
    }
}

fn draw_toolbar_icon(
    pixmap: &mut PixmapMut<'_>,
    action: ToolbarAction,
    cx: f32,
    cy: f32,
    s: f32,
    color: Color,
) {
    match action {
        ToolbarAction::SelectTool(AnnotationTool::Rect) => {
            stroke_rounded_rect(
                pixmap,
                cx - 6.5 * s,
                cy - 5.0 * s,
                13.0 * s,
                10.0 * s,
                1.5 * s,
                1.6 * s,
                color,
            );
        }
        ToolbarAction::SelectTool(AnnotationTool::Ellipse) => {
            stroke_ellipse(pixmap, cx, cy, 6.8 * s, 5.2 * s, 1.6 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Arrow) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5 * s, cy + 5.5 * s);
            pb.line_to(cx + 5.5 * s, cy - 5.5 * s);
            pb.move_to(cx + 0.5 * s, cy - 5.5 * s);
            pb.line_to(cx + 5.5 * s, cy - 5.5 * s);
            pb.line_to(cx + 5.5 * s, cy - 0.5 * s);
            stroke_path(pixmap, pb.finish(), 1.6 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Line) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 6.0 * s, cy + 5.0 * s);
            pb.line_to(cx + 6.0 * s, cy - 5.0 * s);
            stroke_path(pixmap, pb.finish(), 1.7 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Freehand) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5 * s, cy + 4.5 * s);
            pb.line_to(cx - 3.5 * s, cy + 5.5 * s);
            pb.line_to(cx + 5.5 * s, cy - 3.5 * s);
            pb.line_to(cx + 3.5 * s, cy - 5.5 * s);
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Highlighter) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5 * s, cy + 3.0 * s);
            pb.line_to(cx + 2.5 * s, cy - 5.0 * s);
            pb.line_to(cx + 5.5 * s, cy - 2.0 * s);
            pb.line_to(cx - 2.5 * s, cy + 6.0 * s);
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
            fill_rect_color(pixmap, cx - 6.0 * s, cy + 5.5 * s, 12.0 * s, 1.6 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Text) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5 * s, cy - 5.5 * s);
            pb.line_to(cx + 5.5 * s, cy - 5.5 * s);
            pb.move_to(cx, cy - 5.5 * s);
            pb.line_to(cx, cy + 6.0 * s);
            pb.move_to(cx - 2.5 * s, cy + 6.0 * s);
            pb.line_to(cx + 2.5 * s, cy + 6.0 * s);
            stroke_path(pixmap, pb.finish(), 1.7 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Mosaic) => {
            let cell = 3.2 * s;
            let start_x = cx - 5.6 * s;
            let start_y = cy - 5.6 * s;
            for r in 0..3 {
                for c in 0..3 {
                    if (r + c) % 2 == 0 {
                        fill_rect_color(
                            pixmap,
                            start_x + (c as f32) * 4.0 * s,
                            start_y + (r as f32) * 4.0 * s,
                            cell,
                            cell,
                            color,
                        );
                    }
                }
            }
        }
        ToolbarAction::SelectTool(AnnotationTool::Blur) => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 6.2 * s);
            pb.cubic_to(
                cx + 5.5 * s,
                cy - 0.5 * s,
                cx + 5.2 * s,
                cy + 6.0 * s,
                cx,
                cy + 6.0 * s,
            );
            pb.cubic_to(
                cx - 5.2 * s,
                cy + 6.0 * s,
                cx - 5.5 * s,
                cy - 0.5 * s,
                cx,
                cy - 6.2 * s,
            );
            pb.close();
            stroke_path(pixmap, pb.finish(), 1.6 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::StepBadge) => {
            stroke_circle(pixmap, cx, cy, 6.5 * s, 1.5 * s, color);
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 1.5 * s, cy - 2.0 * s);
            pb.line_to(cx + 0.3 * s, cy - 3.4 * s);
            pb.line_to(cx + 0.3 * s, cy + 3.4 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::SelectTool(AnnotationTool::Select) => {
            stroke_circle(pixmap, cx, cy, 4.0 * s, 1.5 * s, color);
        }
        ToolbarAction::Undo => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5 * s, cy - 1.5 * s);
            pb.line_to(cx - 2.5 * s, cy - 4.5 * s);
            pb.move_to(cx - 5.5 * s, cy - 1.5 * s);
            pb.line_to(cx - 2.5 * s, cy + 1.5 * s);
            pb.move_to(cx - 5.0 * s, cy - 1.5 * s);
            pb.line_to(cx + 2.5 * s, cy - 1.5 * s);
            pb.cubic_to(
                cx + 6.0 * s,
                cy - 1.5 * s,
                cx + 6.0 * s,
                cy + 4.5 * s,
                cx + 1.5 * s,
                cy + 4.5 * s,
            );
            pb.line_to(cx - 2.0 * s, cy + 4.5 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::Redo => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx + 5.5 * s, cy - 1.5 * s);
            pb.line_to(cx + 2.5 * s, cy - 4.5 * s);
            pb.move_to(cx + 5.5 * s, cy - 1.5 * s);
            pb.line_to(cx + 2.5 * s, cy + 1.5 * s);
            pb.move_to(cx + 5.0 * s, cy - 1.5 * s);
            pb.line_to(cx - 2.5 * s, cy - 1.5 * s);
            pb.cubic_to(
                cx - 6.0 * s,
                cy - 1.5 * s,
                cx - 6.0 * s,
                cy + 4.5 * s,
                cx - 1.5 * s,
                cy + 4.5 * s,
            );
            pb.line_to(cx + 2.0 * s, cy + 4.5 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::Ocr => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 6.0 * s, cy - 2.5 * s);
            pb.line_to(cx - 6.0 * s, cy - 6.0 * s);
            pb.line_to(cx - 2.5 * s, cy - 6.0 * s);
            pb.move_to(cx + 2.5 * s, cy - 6.0 * s);
            pb.line_to(cx + 6.0 * s, cy - 6.0 * s);
            pb.line_to(cx + 6.0 * s, cy - 2.5 * s);
            pb.move_to(cx - 6.0 * s, cy + 2.5 * s);
            pb.line_to(cx - 6.0 * s, cy + 6.0 * s);
            pb.line_to(cx - 2.5 * s, cy + 6.0 * s);
            pb.move_to(cx + 2.5 * s, cy + 6.0 * s);
            pb.line_to(cx + 6.0 * s, cy + 6.0 * s);
            pb.line_to(cx + 6.0 * s, cy + 2.5 * s);
            pb.move_to(cx - 3.2 * s, cy - 1.5 * s);
            pb.line_to(cx + 3.2 * s, cy - 1.5 * s);
            pb.move_to(cx - 3.2 * s, cy + 1.8 * s);
            pb.line_to(cx + 1.8 * s, cy + 1.8 * s);
            stroke_path(pixmap, pb.finish(), 1.4 * s, color);
        }
        ToolbarAction::ScrollCapture => {
            stroke_rounded_rect(
                pixmap,
                cx - 5.5 * s,
                cy - 6.0 * s,
                11.0 * s,
                12.0 * s,
                2.0 * s,
                1.4 * s,
                color,
            );
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 3.0 * s);
            pb.line_to(cx, cy + 3.0 * s);
            pb.move_to(cx - 2.6 * s, cy + 0.6 * s);
            pb.line_to(cx, cy + 3.2 * s);
            pb.line_to(cx + 2.6 * s, cy + 0.6 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::Record => {
            stroke_circle(pixmap, cx, cy, 6.2 * s, 1.5 * s, color);
            fill_circle(pixmap, cx, cy, 2.8 * s, color);
        }
        ToolbarAction::Pin => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 1.0 * s, cy - 6.0 * s);
            pb.line_to(cx + 5.5 * s, cy + 0.5 * s);
            pb.move_to(cx + 0.5 * s, cy - 4.5 * s);
            pb.line_to(cx - 2.8 * s, cy - 0.8 * s);
            pb.line_to(cx + 0.8 * s, cy + 2.8 * s);
            pb.line_to(cx + 4.5 * s, cy - 0.5 * s);
            pb.move_to(cx - 1.0 * s, cy + 1.0 * s);
            pb.line_to(cx - 5.8 * s, cy + 5.8 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::Save => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy - 5.8 * s);
            pb.line_to(cx, cy + 2.2 * s);
            pb.move_to(cx - 3.2 * s, cy - 0.8 * s);
            pb.line_to(cx, cy + 2.5 * s);
            pb.line_to(cx + 3.2 * s, cy - 0.8 * s);
            pb.move_to(cx - 5.8 * s, cy + 3.0 * s);
            pb.line_to(cx - 5.8 * s, cy + 5.5 * s);
            pb.line_to(cx + 5.8 * s, cy + 5.5 * s);
            pb.line_to(cx + 5.8 * s, cy + 3.0 * s);
            stroke_path(pixmap, pb.finish(), 1.5 * s, color);
        }
        ToolbarAction::SaveAs => {
            let mut pb = PathBuilder::new();
            // Folder outline
            pb.move_to(cx - 6.0 * s, cy - 4.5 * s);
            pb.line_to(cx - 1.5 * s, cy - 4.5 * s);
            pb.line_to(cx, cy - 2.8 * s);
            pb.line_to(cx + 6.0 * s, cy - 2.8 * s);
            pb.line_to(cx + 6.0 * s, cy + 5.2 * s);
            pb.line_to(cx - 6.0 * s, cy + 5.2 * s);
            pb.close();
            // Small export arrow inside folder
            pb.move_to(cx, cy - 0.8 * s);
            pb.line_to(cx, cy + 3.2 * s);
            pb.move_to(cx - 2.4 * s, cy + 1.0 * s);
            pb.line_to(cx, cy + 3.4 * s);
            pb.line_to(cx + 2.4 * s, cy + 1.0 * s);
            stroke_path(pixmap, pb.finish(), 1.45 * s, color);
        }
        ToolbarAction::Cancel => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 4.8 * s, cy - 4.8 * s);
            pb.line_to(cx + 4.8 * s, cy + 4.8 * s);
            pb.move_to(cx + 4.8 * s, cy - 4.8 * s);
            pb.line_to(cx - 4.8 * s, cy + 4.8 * s);
            stroke_path(pixmap, pb.finish(), 1.7 * s, color);
        }
        ToolbarAction::Copy => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.2 * s, cy + 0.4 * s);
            pb.line_to(cx - 1.4 * s, cy + 4.2 * s);
            pb.line_to(cx + 5.6 * s, cy - 4.2 * s);
            stroke_path(pixmap, pb.finish(), 2.0 * s, color);
        }
    }
}

fn render_pending_texts_cached(
    hdc: HDC,
    texts: &[PendingText],
    font_cache: &mut HashMap<(i32, bool), HFONT>,
) {
    if texts.is_empty() {
        return;
    }
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
    }
    for item in texts {
        let key = (item.font_px.max(10), item.semibold);
        let font = *font_cache.entry(key).or_insert_with(|| {
            let weight = if item.semibold {
                FW_SEMIBOLD.0 as i32
            } else {
                FW_MEDIUM.0 as i32
            };
            create_ui_font(key.0, weight)
        });
        let prev = if !font.is_invalid() {
            unsafe { Some(SelectObject(hdc, HGDIOBJ(font.0))) }
        } else {
            None
        };
        let col = COLORREF(
            u32::from(item.color.r)
                | (u32::from(item.color.g) << 8)
                | (u32::from(item.color.b) << 16),
        );
        unsafe {
            SetTextColor(hdc, col);
        }
        let mut wide: Vec<u16> = item.text.encode_utf16().collect();
        let mut r = RECT {
            left: item.rect.x,
            top: item.rect.y,
            right: item.rect.right(),
            bottom: item.rect.bottom(),
        };
        let flags = if item.centered {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        } else {
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        };
        unsafe {
            let _ = DrawTextW(hdc, &mut wide, &mut r, flags);
            if let Some(old) = prev {
                let _ = SelectObject(hdc, old);
            }
        }
    }
}

pub(crate) fn create_ui_font(height_px: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    unsafe {
        CreateFontW(
            -height_px.max(10),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

pub(crate) fn estimate_text_width(text: &str, font_px: i32) -> i32 {
    let mut units = 0.0_f32;
    for ch in text.chars() {
        units += if ch.is_ascii() { 0.56 } else { 1.05 };
    }
    (units * (font_px as f32)).ceil() as i32
}

// ---------------------------------------------------------------------------
// Fast BGRA rectangle blitting, alpha compositing, and dirty-rect algebra
// ---------------------------------------------------------------------------

#[inline]
fn intersect_rect(a: RectI32, b: RectI32) -> Option<RectI32> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    if x1 > x0 && y1 > y0 {
        Some(RectI32::new(x0, y0, x1 - x0, y1 - y0))
    } else {
        None
    }
}

#[inline]
fn expand_rect(r: RectI32, pad: i32) -> RectI32 {
    RectI32::new(
        r.x.saturating_sub(pad),
        r.y.saturating_sub(pad),
        r.width.saturating_add(pad * 2),
        r.height.saturating_add(pad * 2),
    )
}

#[inline]
fn union_rect(a: RectI32, b: RectI32) -> RectI32 {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.right().max(b.right());
    let y1 = a.bottom().max(b.bottom());
    RectI32::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Computes `a \ b` as at most 4 non-overlapping rectangular strips.
fn subtract_rect(a: RectI32, b: RectI32) -> Vec<RectI32> {
    let Some(inter) = intersect_rect(a, b) else {
        return vec![a];
    };
    let mut out = Vec::with_capacity(4);
    // Top strip
    if inter.y > a.y {
        out.push(RectI32::new(a.x, a.y, a.width, inter.y - a.y));
    }
    // Bottom strip
    if a.bottom() > inter.bottom() {
        out.push(RectI32::new(
            a.x,
            inter.bottom(),
            a.width,
            a.bottom() - inter.bottom(),
        ));
    }
    // Left strip
    if inter.x > a.x {
        out.push(RectI32::new(a.x, inter.y, inter.x - a.x, inter.height));
    }
    // Right strip
    if a.right() > inter.right() {
        out.push(RectI32::new(
            inter.right(),
            inter.y,
            a.right() - inter.right(),
            inter.height,
        ));
    }
    out
}

/// Coalesces overlapping or nearby dirty rects so `BitBlt` transfers minimal pixels in minimal calls.
fn coalesce_dirty_rects(rects: &[RectI32], bounds: RectI32) -> Vec<RectI32> {
    let mut out: Vec<RectI32> = Vec::with_capacity(rects.len().min(24));
    for &raw in rects {
        let Some(r) = intersect_rect(raw, bounds) else {
            continue;
        };
        let mut merged = r;
        let mut i = 0;
        while i < out.len() {
            let existing = out[i];
            if existing == merged {
                out.swap_remove(i);
                continue;
            }
            let expanded = expand_rect(existing, 4);
            if intersect_rect(expanded, merged).is_some() {
                let candidate = union_rect(existing, merged);
                let area_a = i64::from(existing.width) * i64::from(existing.height);
                let area_b = i64::from(merged.width) * i64::from(merged.height);
                let area_u = i64::from(candidate.width) * i64::from(candidate.height);
                // Guard against area explosion: never merge 4 thin selection border strips that
                // meet at corners into a giant full-selection BitBlt covering millions of clean pixels.
                let sum = area_a + area_b;
                if area_u <= sum + (sum / 5) + 4096 {
                    merged = candidate;
                    out.swap_remove(i);
                    continue;
                }
            }
            i += 1;
        }
        out.push(merged);
    }
    out
}

fn copy_rect_bgra(dst: &mut [u8], src: &[u8], stride_w: u32, rect: RectI32) {
    if rect.width <= 0 || rect.height <= 0 {
        return;
    }
    let stride_bytes = (stride_w as usize) * 4;
    let row_bytes = (rect.width as usize) * 4;
    let x_bytes = (rect.x as usize) * 4;
    for y in rect.y..rect.bottom() {
        let off = (y as usize) * stride_bytes + x_bytes;
        dst[off..off + row_bytes].copy_from_slice(&src[off..off + row_bytes]);
    }
}

fn fill_opaque_rect_bgra(dst: &mut [u8], stride_w: u32, rect: RectI32, bgra: [u8; 4]) {
    if rect.width <= 0 || rect.height <= 0 {
        return;
    }
    let stride = stride_w as usize;
    let x0 = rect.x as usize;
    let x1 = rect.right() as usize;
    for y in rect.y..rect.bottom() {
        let row = (y as usize) * stride;
        let slice = &mut dst[(row + x0) * 4..(row + x1) * 4];
        for px in slice.as_chunks_mut::<4>().0 {
            *px = bgra;
        }
    }
}

fn blend_solid_rect_bgra(dst: &mut [u8], stride_w: u32, rect: RectI32, bgr: [u8; 3], alpha: u8) {
    if rect.width <= 0 || rect.height <= 0 || alpha == 0 {
        return;
    }
    let a = u32::from(alpha);
    let inv = 255 - a;
    let sb = u32::from(bgr[0]) * a;
    let sg = u32::from(bgr[1]) * a;
    let sr = u32::from(bgr[2]) * a;
    let stride = stride_w as usize;
    let x0 = rect.x as usize;
    let x1 = rect.right() as usize;
    for y in rect.y..rect.bottom() {
        let row = (y as usize) * stride;
        let slice = &mut dst[(row + x0) * 4..(row + x1) * 4];
        for px in slice.as_chunks_mut::<4>().0 {
            px[0] = ((sb + u32::from(px[0]) * inv + 127) / 255) as u8;
            px[1] = ((sg + u32::from(px[1]) * inv + 127) / 255) as u8;
            px[2] = ((sr + u32::from(px[2]) * inv + 127) / 255) as u8;
            px[3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_local_bgra(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    ox: i32,
    oy: i32,
    rw: u32,
    rh: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
) {
    if rw == 0 || rh == 0 || src_w == 0 || src_h == 0 {
        return;
    }
    let start_x = ox.max(0) as u32;
    let start_y = oy.max(0) as u32;
    let end_x = (ox + rw as i32).min(dst_w as i32).max(0) as u32;
    let end_y = (oy + rh as i32).min(dst_h as i32).max(0) as u32;
    if end_x <= start_x || end_y <= start_y {
        return;
    }

    if src_w == rw && src_h == rh {
        let copy_px = (end_x - start_x) as usize;
        let row_bytes = copy_px * 4;
        let sx0 = (start_x as i32 - ox) as usize;
        for y in start_y..end_y {
            let sy = (y as i32 - oy) as usize;
            let s_off = (sy * (src_w as usize) + sx0) * 4;
            let d_off = ((y as usize) * (dst_w as usize) + (start_x as usize)) * 4;
            dst[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
        }
    } else {
        let sx = f64::from(src_w) / f64::from(rw);
        let sy = f64::from(src_h) / f64::from(rh);
        for y in start_y..end_y {
            let src_y = ((f64::from(y as i32 - oy) * sy).floor() as u32).min(src_h - 1);
            let s_row = (src_y as usize) * (src_w as usize) * 4;
            let d_row = (y as usize) * (dst_w as usize) * 4;
            for x in start_x..end_x {
                let src_x = ((f64::from(x as i32 - ox) * sx).floor() as u32).min(src_w - 1);
                let s_off = s_row + (src_x as usize) * 4;
                let d_off = d_row + (x as usize) * 4;
                dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
            }
        }
    }
}

/// Composites a premultiplied RGBA `tiny-skia` pixmap onto an opaque BGRA DIB buffer.
#[allow(clippy::too_many_arguments)]
fn blend_pixmap_into_dib(
    dib: &mut [u8],
    dib_w: u32,
    dib_h: u32,
    dst_x: i32,
    dst_y: i32,
    pm_rgba: &[u8],
    pm_w: u32,
    pm_h: u32,
) {
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + pm_w as i32).min(dib_w as i32);
    let y1 = (dst_y + pm_h as i32).min(dib_h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let sx0 = (x0 - dst_x) as usize;
    let copy_w = (x1 - x0) as usize;
    let dib_stride = dib_w as usize;
    let pm_stride = pm_w as usize;

    for dy in y0..y1 {
        let sy = (dy - dst_y) as usize;
        let s_start = (sy * pm_stride + sx0) * 4;
        let d_start = ((dy as usize) * dib_stride + (x0 as usize)) * 4;
        let s_row = &pm_rgba[s_start..s_start + copy_w * 4];
        let d_row = &mut dib[d_start..d_start + copy_w * 4];
        for (dpx, spx) in d_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(s_row.as_chunks::<4>().0.iter())
        {
            let sa = spx[3];
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dpx[0] = spx[2];
                dpx[1] = spx[1];
                dpx[2] = spx[0];
                dpx[3] = 255;
            } else {
                let inv = u32::from(255 - sa);
                dpx[0] = (u32::from(spx[2]) + (u32::from(dpx[0]) * inv + 127) / 255).min(255) as u8;
                dpx[1] = (u32::from(spx[1]) + (u32::from(dpx[1]) * inv + 127) / 255).min(255) as u8;
                dpx[2] = (u32::from(spx[0]) + (u32::from(dpx[2]) * inv + 127) / 255).min(255) as u8;
                dpx[3] = 255;
            }
        }
    }
}

pub(crate) fn to_skia_color(c: ColorRgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

pub(crate) fn to_skia_color_alpha(c: ColorRgba, alpha: u8) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, alpha)
}

pub(crate) fn fill_rect_color(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub(crate) fn fill_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    line_width: f32,
    color: Color,
) {
    stroke_path(pixmap, rounded_rect_path(x, y, w, h, radius), line_width, color);
}

pub(crate) fn fill_circle(pixmap: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, color: Color) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

pub(crate) fn stroke_circle(
    pixmap: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    line_width: f32,
    color: Color,
) {
    stroke_path(pixmap, PathBuilder::from_circle(cx, cy, r), line_width, color);
}

fn stroke_ellipse(
    pixmap: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    line_width: f32,
    color: Color,
) {
    let Some(rect) = Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0) else {
        return;
    };
    stroke_path(pixmap, PathBuilder::from_oval(rect), line_width, color);
}

pub(crate) fn stroke_path(
    pixmap: &mut PixmapMut<'_>,
    path: Option<Path>,
    line_width: f32,
    color: Color,
) {
    let Some(path) = path else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: line_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    if r <= 0.01 {
        return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let k = r * 0.552_284_8;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use pinex_canvas::doc::ToolStyle;
    use pinex_capture::DisplayFrame;
    use pinex_core::geometry::DisplayInfo;
    use pinex_core::image_buf::RgbaBuffer;
    use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

    use crate::state::{Modifiers, MouseButton};
    use crate::toolbar::UiPlatform;

    fn synthetic_4k_windows_session() -> CaptureSession {
        let w = 3840u32;
        let h = 2160u32;
        let mut buf = RgbaBuffer::new_solid(w, h, [242, 244, 248, 255]).expect("4k buffer");
        // Paint a dark sidebar and content card so clear/dimmed/loupe contrast is visually rich.
        let px = buf.pixels_mut();
        for y in 0..h {
            let row = (y as usize) * (w as usize) * 4;
            for x in 0..w {
                let off = row + (x as usize) * 4;
                if x < 640 {
                    px[off] = 32;
                    px[off + 1] = 36;
                    px[off + 2] = 44;
                    px[off + 3] = 255;
                } else if (840..2800).contains(&x) && (260..1680).contains(&y) {
                    px[off] = 255;
                    px[off + 1] = 255;
                    px[off + 2] = 255;
                    px[off + 3] = 255;
                }
            }
        }
        let display = DisplayInfo {
            id: 1,
            name: "4K-225".to_string(),
            bounds: RectI32::new(0, 0, w as i32, h as i32),
            scale_factor: 2.25,
            is_primary: true,
        };
        let frame = DisplayFrame {
            display,
            buffer: buf,
        };
        let candidates = vec![
            SnapCandidate {
                bounds: RectI32::new(840, 260, 1960, 1420),
                title: "Content Card".to_string(),
                app_name: "Demo".to_string(),
                z_order: 1,
                is_element: true,
                owner_pid: 100,
                window_handle: 1,
            },
            SnapCandidate {
                bounds: RectI32::new(0, 0, 3840, 2160),
                title: "Main Window".to_string(),
                app_name: "Demo".to_string(),
                z_order: 2,
                is_element: false,
                owner_pid: 100,
                window_handle: 1,
            },
        ];
        CaptureSession::new(vec![frame], candidates)
    }

    fn export_dib_to_png(dib: &PersistentDibSurface, path: &std::path::Path) {
        let raw = unsafe { std::slice::from_raw_parts(dib.bits, dib.byte_len) };
        let mut rgba = vec![0u8; dib.byte_len];
        for (d, s) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(raw.as_chunks::<4>().0.iter()) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
        let img = RgbaBuffer::from_raw(dib.width, dib.height, rgba).expect("rgba from dib");
        let png = img.encode_png().expect("encode png");
        std::fs::write(path, png).expect("write audit snapshot");
    }

    #[test]
    fn incremental_4k_225_dib_renderer_clears_old_hud_cleanly_and_stays_fast() {
        let session = synthetic_4k_windows_session();
        let bounds = session.virtual_bounds();
        let (backdrop_bgra, dimmed_bgra, backdrop_w, backdrop_h) =
            build_virtual_backdrops_bgra(&session);
        assert_eq!((backdrop_w, backdrop_h), (3840, 2160));

        let mut controller = CaptureController::new(bounds);
        controller.set_safe_work_areas(vec![RectI32::new(0, 0, 3840, 2052)]);
        controller.set_ui_scale(2.25);
        controller.begin_session(
            bounds,
            session.snap_candidates().to_vec(),
            true,
            true,
            UiLocale::ZhCn,
        );
        controller.set_hovered_hex_color("#FFFFFF".to_string());

        let mut state = OverlayWindowState {
            controller,
            session: Some(session),
            visual_snap: None,
            backdrop_bgra,
            dimmed_bgra,
            backdrop_w,
            backdrop_h,
            dib_surface: None,
            font_cache: HashMap::new(),
            prev_clear_rect: None,
            prev_hud_rects: Vec::new(),
            prev_ann_sig: None,
            prev_preview_local: None,
            ann_cache: None,
            last_blitted_pixels: 0,
            theme: UiTheme::Dark,
            palette: HudPalette::for_platform(UiPlatform::Windows, UiTheme::Dark),
            edit_hwnd: None,
            edit_font: None,
            edit_bg_brush: None,
            callback: None,
            hovered_action: None,
            hovered_style_index: None,
            last_mouse_pos: None,
            last_cursor_id: 0,
            cached_cursor: HCURSOR::default(),
            last_uia_owner_pid: 0,
            last_uia_elements: Vec::new(),
            submitted_uia_gen: 0,
            applied_uia_gen: 0,
            uia_worker: None,
            pending_left_up_outcome: None,
            pending_right_up_outcome: None,
        };

        let screen_dc = unsafe { GetDC(None) };
        let off_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };

        // Frame 0: HoverSnap over content card.
        let _ = state.controller.on_mouse_move(PointI32::new(1400, 720));
        paint_overlay_frame(off_dc, None, &mut state);

        // Verify bright interior pixel vs dimmed exterior pixel.
        {
            let dib = state.dib_surface.as_ref().expect("dib created");
            let raw = unsafe { std::slice::from_raw_parts(dib.bits, dib.byte_len) };
            let inside_off = ((700usize * 3840) + 1200) * 4;
            assert!(raw[inside_off] >= 250, "inside selection must be bright white");
            let outside_off = ((100usize * 3840) + 100) * 4;
            assert!(
                raw[outside_off] < 35,
                "outside selection must remain dimmed, got {}",
                raw[outside_off]
            );
        }

        // Benchmark 30 incremental hover frames (moving loupe across 4K canvas while snap rect stays stable).
        let t0 = Instant::now();
        let mut max_hover_blitted: u64 = 0;
        for i in 0..30 {
            let pt = PointI32::new(1100 + i * 24, 520 + i * 16);
            let _ = state.controller.on_mouse_move(pt);
            paint_overlay_frame(off_dc, None, &mut state);
            max_hover_blitted = max_hover_blitted.max(state.last_blitted_pixels);
        }
        let hover_avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 30.0;
        // Area-explosion guard: 4 thin borders + old/new loupe must stay well below 6% of 4K screen
        // (formerly > 33% / 2.78M+ px when coalesce_dirty_rects merged the 4 corner-touching borders).
        assert!(
            max_hover_blitted < 500_000,
            "4K hover frame blitted too many pixels ({max_hover_blitted}); dirty-rect area explosion regression!"
        );

        if let Ok(out_dir) = std::env::var("PINEX_AUDIT_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(&out_dir);
            let _ = std::fs::create_dir_all(&dir);
            if let Some(dib) = state.dib_surface.as_ref() {
                export_dib_to_png(dib, &dir.join("overlay_4k_225_hover.png"));
            }
        }

        // Transition to Annotating on content card with vector annotations and scaled toolbar.
        let _ = state.controller.on_mouse_down(
            PointI32::new(1400, 720),
            MouseButton::Left,
            Modifiers::default(),
        );
        let _ = state
            .controller
            .on_mouse_up(PointI32::new(1400, 720), MouseButton::Left);
        assert_eq!(*state.controller.phase(), CapturePhase::Annotating);
        let _ = state
            .controller
            .apply_toolbar_action(ToolbarAction::SelectTool(AnnotationTool::Rect));
        state.controller.doc_mut().push_op(AnnotationOp::Rect {
            id: AnnotationId(1),
            bounds: RectI32::new(140, 120, 620, 340),
            style: ToolStyle::default(),
        });
        state.controller.doc_mut().push_op(AnnotationOp::Arrow {
            id: AnnotationId(2),
            start: PointF32::new(810.0, 700.0),
            end: PointF32::new(620.0, 430.0),
            style: ToolStyle {
                color: ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF),
                stroke_width: 4.0,
                ..ToolStyle::default()
            },
        });
        state.controller.doc_mut().push_op(AnnotationOp::StepBadge {
            id: AnnotationId(3),
            center: PointF32::new(140.0, 120.0),
            number: 1,
            radius: 14.0,
            style: ToolStyle {
                color: ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF),
                ..ToolStyle::default()
            },
        });

        paint_overlay_frame(off_dc, None, &mut state);

        // Moving mouse with committed annotations present must NOT re-blit the whole selection.
        let _ = state.controller.on_mouse_move(PointI32::new(1450, 760));
        paint_overlay_frame(off_dc, None, &mut state);
        assert!(
            state.last_blitted_pixels < 600_000,
            "idle mouse move in Annotating re-blitted {} pixels instead of small HUD strips",
            state.last_blitted_pixels
        );

        if let Ok(out_dir) = std::env::var("PINEX_AUDIT_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(&out_dir);
            if let Some(dib) = state.dib_surface.as_ref() {
                export_dib_to_png(dib, &dir.join("overlay_4k_225_annotating.png"));
            }
        }

        state.release_gdi_resources();
        unsafe {
            let _ = DeleteDC(off_dc);
            let _ = ReleaseDC(None, screen_dc);
        }

        // Even in unoptimized debug builds, incremental 4K hover rendering should stay well under 120ms/frame
        // (and under ~2-4ms in Release builds).
        assert!(
            hover_avg_ms < 120.0,
            "4K 225% incremental hover frame took too long: {hover_avg_ms:.2} ms"
        );
    }

    fn build_realistic_4k_fallback_session(display: DisplayInfo) -> CaptureSession {
        let w = display.bounds.width.max(1) as u32;
        let h = display.bounds.height.max(1) as u32;
        let mut buf = RgbaBuffer::new_solid(w, h, [28, 31, 38, 255]).expect("4k fallback buffer");
        let px = buf.pixels_mut();
        let fill_rect = |pixels: &mut [u8], x0: u32, y0: u32, rw: u32, rh: u32, col: [u8; 4]| {
            let x1 = (x0 + rw).min(w);
            let y1 = (y0 + rh).min(h);
            for y in y0..y1 {
                let row = (y as usize) * (w as usize) * 4;
                for x in x0..x1 {
                    let off = row + (x as usize) * 4;
                    pixels[off..off + 4].copy_from_slice(&col);
                }
            }
        };
        // Realistic Windows 11 4K @ 225% desktop + app window with titlebar, sidebar, cards, buttons.
        fill_rect(px, 0, h.saturating_sub(108), w, 108, [22, 24, 30, 255]); // Taskbar
        fill_rect(px, 240, 120, 3120, 1800, [243, 245, 249, 255]); // Main app window
        fill_rect(px, 240, 120, 3120, 100, [232, 236, 242, 255]); // Titlebar
        fill_rect(px, 240, 220, 560, 1700, [238, 241, 246, 255]); // Sidebar
        fill_rect(px, 800, 220, 2, 1700, [206, 212, 222, 255]); // 2px sidebar divider
        // Three cards inside main content pane
        fill_rect(px, 880, 300, 1120, 660, [255, 255, 255, 255]);
        fill_rect(px, 2060, 300, 1220, 660, [255, 255, 255, 255]);
        fill_rect(px, 880, 1020, 2400, 820, [255, 255, 255, 255]);
        // Accent pill buttons & status chips
        fill_rect(px, 940, 820, 280, 76, [0, 103, 192, 255]);
        fill_rect(px, 1260, 820, 280, 76, [228, 232, 240, 255]);
        // Simulated text rows (small high-contrast glyphs that must NOT trigger micro-box snaps!)
        for row_idx in 0..8u32 {
            let ty = 360 + row_idx * 44;
            for word in 0..6u32 {
                fill_rect(px, 940 + word * 140, ty, 96, 18, [40, 44, 52, 255]);
            }
        }

        let candidates = vec![
            SnapCandidate {
                bounds: RectI32::new(
                    display.bounds.x + 240,
                    display.bounds.y + 120,
                    3120,
                    1800,
                ),
                title: "Workbench".to_string(),
                app_name: "DemoApp".to_string(),
                z_order: 1,
                is_element: false,
                owner_pid: 400,
                window_handle: 1,
            },
            SnapCandidate {
                bounds: display.bounds,
                title: display.name.clone(),
                app_name: display.name.clone(),
                z_order: 2,
                is_element: false,
                owner_pid: 0,
                window_handle: 0,
            },
        ];
        CaptureSession::new(vec![DisplayFrame { display, buffer: buf }], candidates)
    }

    #[test]
    #[ignore = "manual local Windows 4K/HiDPI visual and FPS audit"]
    fn audit_live_windows_4k_225_fps_and_visuals() {
        use pinex_capture::CaptureBackend;

        let backend = pinex_capture::windows::WindowsCaptureBackend::new();
        let displays = backend.list_displays().expect("enumerate local Windows displays");
        let primary = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .cloned()
            .expect("at least one display");
        println!(
            "LOCAL_DISPLAY name={} bounds={}x{} scale={:.2}x",
            primary.name, primary.bounds.width, primary.bounds.height, primary.scale_factor
        );

        let t_cap = Instant::now();
        let (session, source) = match backend.capture_all_displays(&[], true) {
            Ok(s) => (s, "live-gdi"),
            Err(err) => {
                println!("LIVE_GDI_UNAVAILABLE ({err}); using realistic 4K desktop scene matching local display geometry");
                (build_realistic_4k_fallback_session(primary), "realistic-local-geometry")
            }
        };
        let cap_ms = t_cap.elapsed().as_secs_f64() * 1000.0;
        let bounds = session.virtual_bounds();
        let scale = session.ui_scale_for_rect(&bounds) as f32;
        println!(
            "SESSION source={} bounds={}x{} scale={:.2}x capture_ms={:.2} candidates={}",
            source,
            bounds.width,
            bounds.height,
            scale,
            cap_ms,
            session.snap_candidates().len()
        );

        let t_snap = Instant::now();
        let visual_snap = VisualSnapIndex::from_session(&session);
        let snap_build_ms = t_snap.elapsed().as_secs_f64() * 1000.0;

        let mut query_us = Vec::new();
        let mut min_snap_dim = i32::MAX;
        let mut snap_hits = 0usize;
        for gy in 1..=5 {
            for gx in 1..=5 {
                let pt = PointI32::new(
                    bounds.x + bounds.width * gx / 6,
                    bounds.y + bounds.height * gy / 6,
                );
                let tq = Instant::now();
                let rects = visual_snap.query_at(pt, bounds);
                query_us.push(tq.elapsed().as_secs_f64() * 1_000_000.0);
                for r in rects {
                    snap_hits += 1;
                    min_snap_dim = min_snap_dim.min(r.width.min(r.height));
                }
            }
        }
        let avg_query_us = query_us.iter().sum::<f64>() / query_us.len().max(1) as f64;
        println!(
            "VISUAL_SNAP build_ms={:.2} avg_query_us={:.1} hits={} min_dim_px={}",
            snap_build_ms,
            avg_query_us,
            snap_hits,
            if min_snap_dim == i32::MAX { 0 } else { min_snap_dim }
        );

        let t_bg = Instant::now();
        let (backdrop_bgra, dimmed_bgra, backdrop_w, backdrop_h) =
            build_virtual_backdrops_bgra(&session);
        let bg_ms = t_bg.elapsed().as_secs_f64() * 1000.0;
        println!(
            "BACKDROP_PRECOMPUTE {}x{} ms={:.2}",
            backdrop_w, backdrop_h, bg_ms
        );

        let mut controller = CaptureController::new(bounds);
        controller.set_safe_work_areas(pinex_capture::windows::list_work_areas());
        controller.set_ui_scale(scale);
        controller.begin_session(
            bounds,
            session.snap_candidates().to_vec(),
            true,
            true,
            UiLocale::ZhCn,
        );
        controller.set_hovered_hex_color("#20242A".to_string());

        let mut state = OverlayWindowState {
            controller,
            session: Some(session),
            visual_snap: Some(visual_snap),
            backdrop_bgra,
            dimmed_bgra,
            backdrop_w,
            backdrop_h,
            dib_surface: None,
            font_cache: HashMap::new(),
            prev_clear_rect: None,
            prev_hud_rects: Vec::new(),
            prev_ann_sig: None,
            prev_preview_local: None,
            ann_cache: None,
            last_blitted_pixels: 0,
            theme: UiTheme::Dark,
            palette: HudPalette::for_platform(UiPlatform::Windows, UiTheme::Dark),
            edit_hwnd: None,
            edit_font: None,
            edit_bg_brush: None,
            callback: None,
            hovered_action: None,
            hovered_style_index: None,
            last_mouse_pos: None,
            last_cursor_id: 0,
            cached_cursor: HCURSOR::default(),
            last_uia_owner_pid: 0,
            last_uia_elements: Vec::new(),
            submitted_uia_gen: 0,
            applied_uia_gen: 0,
            uia_worker: None,
            pending_left_up_outcome: None,
            pending_right_up_outcome: None,
        };

        let screen_dc = unsafe { GetDC(None) };
        let off_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
        let full_rc = RECT {
            left: 0,
            top: 0,
            right: backdrop_w as i32,
            bottom: backdrop_h as i32,
        };

        // Warmup first frame (creates persistent DIB and paints full screen once).
        let p0 = PointI32::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
        let _ = state.controller.on_mouse_move(p0);
        let t_first = Instant::now();
        paint_overlay_frame(off_dc, None, &mut state);
        let first_frame_ms = t_first.elapsed().as_secs_f64() * 1000.0;

        // 60 incremental hover-move + visual-snap frames across the live 4K desktop.
        let mut hover_times = Vec::with_capacity(60);
        let mut hover_blitted_sum: u64 = 0;
        for i in 0..60 {
            let pt = PointI32::new(
                bounds.x + (bounds.width / 5) + ((i * 37) % (bounds.width * 3 / 5)),
                bounds.y + (bounds.height / 5) + ((i * 23) % (bounds.height * 3 / 5)),
            );
            let _ = state.controller.on_mouse_move(pt);
            if let Some(vs) = state.visual_snap.as_ref() {
                let rects = vs.query_at(pt, bounds);
                let fused = CaptureController::fuse_sub_elements_scaled(
                    &[],
                    &rects,
                    pt,
                    "Desktop",
                    0,
                    0,
                    scale,
                );
                let _ = state.controller.set_dynamic_elements(fused);
            }
            let tf = Instant::now();
            paint_overlay_frame(off_dc, None, &mut state);
            hover_times.push(tf.elapsed().as_secs_f64() * 1000.0);
            hover_blitted_sum += state.last_blitted_pixels;
        }
        hover_times.sort_by(|a, b| a.total_cmp(b));
        let hover_avg = hover_times.iter().sum::<f64>() / hover_times.len() as f64;
        let hover_p50 = hover_times[hover_times.len() / 2];
        let hover_p95 = hover_times[(hover_times.len() * 95) / 100];
        let total_screen_px = (backdrop_w as f64) * (backdrop_h as f64);
        let hover_avg_pct = (hover_blitted_sum as f64 / 60.0) * 100.0 / total_screen_px.max(1.0);
        println!(
            "HOVER_60_FRAMES first_ms={:.2} avg_ms={:.2} p50_ms={:.2} p95_ms={:.2} fps={:.1} avg_blit_pct={:.2}%",
            first_frame_ms,
            hover_avg,
            hover_p50,
            hover_p95,
            1000.0 / hover_avg.max(0.001),
            hover_avg_pct
        );

        let out_dir = std::env::var("PINEX_AUDIT_SNAPSHOT_DIR").ok().map(std::path::PathBuf::from);
        if let Some(ref dir) = out_dir {
            let _ = std::fs::create_dir_all(dir);
            if let Some(dib) = state.dib_surface.as_ref() {
                export_dib_to_png(dib, &dir.join("live_4k_hover.png"));
            }
        }

        // Transition into Annotating via drag-select on center region of real 4K screen.
        let sel_x = bounds.x + bounds.width / 5;
        let sel_y = bounds.y + bounds.height / 6;
        let sel_w = (bounds.width * 3) / 5;
        let sel_h = (bounds.height * 3) / 5;
        let _ = state.controller.on_mouse_down(
            PointI32::new(sel_x, sel_y),
            MouseButton::Left,
            Modifiers::default(),
        );
        let _ = state.controller.on_mouse_move(PointI32::new(sel_x + sel_w, sel_y + sel_h));
        let _ = state.controller.on_mouse_up(PointI32::new(sel_x + sel_w, sel_y + sel_h), MouseButton::Left);

        let _ = state
            .controller
            .apply_toolbar_action(ToolbarAction::SelectTool(AnnotationTool::Arrow));
        state.controller.doc_mut().push_op(AnnotationOp::Rect {
            id: AnnotationId(1),
            bounds: RectI32::new(160, 140, 760, 420),
            style: ToolStyle {
                color: ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF),
                stroke_width: 3.0,
                ..ToolStyle::default()
            },
        });
        state.controller.doc_mut().push_op(AnnotationOp::Mosaic {
            id: AnnotationId(2),
            bounds: RectI32::new(1020, 160, 420, 220),
            block_size: 10,
        });
        state.controller.doc_mut().push_op(AnnotationOp::StepBadge {
            id: AnnotationId(3),
            center: PointF32::new(160.0, 140.0),
            number: 1,
            radius: 14.0,
            style: ToolStyle {
                color: ColorRgba::rgba(0xEF, 0x44, 0x44, 0xFF),
                ..ToolStyle::default()
            },
        });

        // First annotating frame builds committed annotation cache (including mosaic).
        let t_ann_first = Instant::now();
        paint_overlay_frame(off_dc, None, &mut state);
        let ann_first_ms = t_ann_first.elapsed().as_secs_f64() * 1000.0;

        // 30 live preview drag frames (drawing an arrow while mosaic & rect stay cached).
        let drag_start = PointI32::new(sel_x + 1150, sel_y + 780);
        let _ = state
            .controller
            .on_mouse_down(drag_start, MouseButton::Left, Modifiers::default());
        let mut drag_times = Vec::with_capacity(30);
        let mut drag_blitted_sum: u64 = 0;
        for i in 1..=30 {
            let cur = PointI32::new(sel_x + 1150 - i * 12, sel_y + 780 - i * 9);
            let _ = state.controller.on_mouse_move(cur);
            let tf = Instant::now();
            paint_overlay_frame(off_dc, None, &mut state);
            drag_times.push(tf.elapsed().as_secs_f64() * 1000.0);
            drag_blitted_sum += state.last_blitted_pixels;
        }
        let _ = state.controller.on_mouse_up(
            PointI32::new(sel_x + 1150 - 360, sel_y + 780 - 270),
            MouseButton::Left,
        );
        paint_overlay_frame(off_dc, None, &mut state);

        drag_times.sort_by(|a, b| a.total_cmp(b));
        let drag_avg = drag_times.iter().sum::<f64>() / drag_times.len() as f64;
        let drag_p95 = drag_times[(drag_times.len() * 95) / 100];
        let drag_avg_pct = (drag_blitted_sum as f64 / 30.0) * 100.0 / total_screen_px.max(1.0);
        println!(
            "ANNOTATE_DRAG_30_FRAMES first_cache_ms={:.2} avg_ms={:.2} p95_ms={:.2} fps={:.1} avg_blit_pct={:.2}%",
            ann_first_ms,
            drag_avg,
            drag_p95,
            1000.0 / drag_avg.max(0.001),
            drag_avg_pct
        );

        if let Some(ref dir) = out_dir {
            if let Some(dib) = state.dib_surface.as_ref() {
                export_dib_to_png(dib, &dir.join("live_4k_annotating_dark.png"));
            }
            // Also render Light theme variant for visual audit.
            state.theme = UiTheme::Light;
            state.palette = HudPalette::for_platform(UiPlatform::Windows, UiTheme::Light);
            paint_overlay_frame(off_dc, Some(full_rc), &mut state);
            if let Some(dib) = state.dib_surface.as_ref() {
                export_dib_to_png(dib, &dir.join("live_4k_annotating_light.png"));
            }
        }

        state.release_gdi_resources();
        unsafe {
            let _ = DeleteDC(off_dc);
            let _ = ReleaseDC(None, screen_dc);
        }
        assert!(hover_avg < 16.6, "Release 4K hover should beat 60 FPS (<16.6ms), got {hover_avg:.2}ms");
    }
}
