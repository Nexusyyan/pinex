#[cfg(target_os = "macos")]
fn main() {
    use std::path::PathBuf;

    let mtm = objc2_foundation::MainThreadMarker::new()
        .expect("harness = false test must execute on macOS main thread");
    let dump_dir = std::env::var_os("PINEX_DUMP_PREVIEW_QA_DIR").map(PathBuf::from);
    pinex_native_ui::macos::scroll_hud::verify_scroll_preview_offscreen(mtm, dump_dir.as_deref());
    pinex_native_ui::macos::ocr_panel::verify_ocr_panel_offscreen(mtm, dump_dir.as_deref());
    pinex_native_ui::macos::overlay::verify_overlay_panel_invariants(mtm);
    pinex_native_ui::macos::record_hud::verify_record_hud_panel_invariants(mtm);
    println!("macos_preview_render: ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
