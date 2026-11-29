<p align="center">
  <img src="assets/social-preview.png" alt="Pinex -- Ultra-low-memory screenshot, annotation, pin, OCR & recording tool" width="840" />
</p>

<h1 align="center">Pinex</h1>

<p align="center">
  <strong>Ultra-low-memory cross-platform screenshot, vector annotation, floating screen pin, native OCR, scroll-capture &amp; recording tool for macOS and Windows.</strong>
</p>

<p align="center">
  <a href="README.zh-CN.md">简体中文</a> ·
  <a href="#why-pinex">Why Pinex</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#development">Development</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-1e293b?style=flat-square" alt="Platform" />
  <img src="https://img.shields.io/badge/idle%20footprint-13%20MB-10b981?style=flat-square" alt="Idle Footprint" />
  <img src="https://img.shields.io/badge/resident%20webviews-0-0067c0?style=flat-square" alt="Zero Resident WebViews" />
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-64748b?style=flat-square" alt="License" />
</p>

---

## Why Pinex

Traditional all-in-one screenshot and pinning tools frequently grow to **500 MB - 1.5 GB+ RAM** over a workday due to bundled AI OCR runtimes, uncompressed 4K/5K framebuffer leaks, bitmap undo stacks, or persistent WebView processes.

**Pinex** is engineered in Rust from Day 1 with strict, measurable memory budgets:

- **13 MB idle physical footprint** (macOS `footprint(1)` verified; **0 persistent WebViews**, **0 background subprocesses**).
- **7.5 MB macOS Release `.app`** bundle (~37x smaller than typical Qt + bundled-AI screenshot suites).
- **Zero-WebView native capture overlay & floating pin windows**: built directly on AppKit `NSPanel`/`CALayer`/`NSVisualEffectView` (macOS) and Win32 `HWND`/DWM (Windows), sharing a pure-Rust `tiny-skia` + lazy `cosmic-text` vector annotation engine.
- **0.0 MB residual RAM from Settings, OCR, and Recording**:
  - Settings UI runs in an isolated ephemeral child worker (`--worker settings`) bridged over JSON-RPC; closing Settings exits the child immediately so the OS reclaims 100% of WebView memory.
  - Offline OCR & QR decoding runs in `--worker ocr` (Apple Vision / Windows Media OCR + `rqrr`) with a 15-second idle TTL self-exit.
  - Screen recording runs in `--worker record` with a bounded 3-frame drop-on-backpressure ring buffer (`AVAssetWriter` / Media Foundation H.264 MP4 + streaming MIT/Apache Rust GIF).
- **Seamless clipboard manager compatibility** (e.g. Palex): writes clean standard OS image formats (`public.png` on macOS, `CF_DIBV5` + `PNG` on Windows) with no concealed/transient flags; local disk history is opt-in and disabled by default.

## Key Features

- **Region Capture & Smart Snapping**: Modern `ScreenCaptureKit` (`SCScreenshotManager`) on macOS 14+ and Per-Monitor DPI capture on Windows, hybrid Visual + AX / UIA snapping with 120Hz morphing highlight (`Tab`/`Space`/wheel cycling, Dock/Taskbar-safe layout), pixel magnifier loupe, and HEX/RGB/HSL color picker.
- **Non-Destructive Vector Annotations**: Rectangle, ellipse, arrow, line, freehand, highlighter, step numbers, native IME text (CJK + Latin), block mosaic, and Gaussian blur -- 100 undo steps take `< 50 KB`.
- **Floating Screen Pins**: Always-on-top native windows with scroll zoom, opacity adjustment, rotation/flip, mouse click-through, idle lossless compression, and in-place re-annotation.
- **Offline OS-Native OCR & QR**: Accurate Chinese/English recognition and QR decoding with zero bundled AI weights.
- **Interactive Long Scrolling Capture**: Live click-through emerald viewfinder, floating control bar, and growing preview strip on both macOS and Windows, powered by downsampled luminance NCC alignment with sticky header/footer masking and bounded-RAM disk spillover.
- **Hardware MP4 & Streaming GIF Recording**: Isolated worker with bounded memory and zero AGPL dependencies.
- **Signed In-App Auto-Update**: Ed25519-verified one-click updates on macOS & Windows via GitHub Releases (`Settings -> General -> Software Updates`), while keeping Portable Mode read-safe.

## Installation

Download the latest release from [GitHub Releases](https://github.com/Nexusyyan/pinex/releases):

- **macOS (Apple Silicon)**: Open `Pinex_<version>_aarch64.dmg` and drag `Pinex.app` into `/Applications`. Because open-source builds use ad-hoc signing, run `xattr -cr /Applications/Pinex.app` on first launch if Gatekeeper warns.
- **Windows (x64 Installer)**: Run `Pinex_<version>_x64-setup.exe` (supports one-click in-app auto-updates).
- **Windows (x64 Portable)**: Extract `pinex-v<version>-x86_64-windows-portable.zip` (includes `portable.json`, stores data in `./pinex-data/`).

## Architecture

- `crates/pinex-core/` -- Geometry, Drop-accounted `RgbaBuffer`, config/Portable Mode, Palex-safe clipboard, real OS footprint sampler, opt-in disk history ring.
- `crates/pinex-canvas/` -- Vector `AnnotationDoc`, `tiny-skia` rasterizer, lazy `cosmic-text` text engine, magnifier loupe.
- `crates/pinex-capture/` -- Native macOS/Windows capture backends, window snap, deterministic 4K mock & memory regression tests.
- `crates/pinex-native-ui/` -- Shared capture/pin/toolbar state machines + native AppKit/Win32 zero-WebView windows.
- `crates/pinex-ocr/` -- Ephemeral `--worker ocr` supervisor + Apple Vision / WinRT OCR + `rqrr`.
- `crates/pinex-scroll/` -- Scrolling capture loop & NCC stitcher.
- `crates/pinex-record/` -- Ephemeral `--worker record` + 3-frame ring + MP4/GIF encoders.
- `src-tauri/` -- Tray-only Tauri v2 host, pre-GUI `--worker` dispatcher, isolated `--worker settings`, autostart, and global hotkeys.
- `src/` -- Bilingual (`en` / `zh-CN`) OS-adaptive Settings & Memory Diagnostics UI.

## Development

```bash
# Install frontend dependencies
pnpm install --frozen-lockfile

# Regenerate all brand icons & social preview from master geometry
node scripts/generate-pinex-assets.mjs

# Run full quality gates
pnpm typecheck && pnpm test && pnpm build
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Build Release app bundle
pnpm tauri build
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
