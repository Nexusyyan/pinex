# Pinex -- Repository Agent Guide

Ultra-low-memory cross-platform screenshot, vector annotation, floating pin, native OCR, scrolling capture, and screen recording desktop utility built with Rust, native OS windows, and an isolated ephemeral Tauri v2 Settings worker (`--worker settings`).

## Stack & Layout

- **Stack**: Rust (edition 2024) + Native OS UI (AppKit/CoreGraphics on macOS, Win32/DWM on Windows) + Tauri v2 (tray-only host + ephemeral `--worker settings`) + React + TypeScript + `pnpm` (single root Cargo Workspace)
- **Key paths**:
  - `crates/pinex-core/` -- Geometry, RGBA image buffers with Drop accounting, config/portable data dir, Palex-safe clipboard, OS physical footprint sampler (`TASK_VM_INFO.phys_footprint` / `GetProcessMemoryInfo`), opt-in disk history ring
  - `crates/pinex-canvas/` -- Non-destructive vector annotation document, tiny-skia renderer (mosaic/Gaussian blur/shapes), lazy-loaded cosmic-text font engine, magnifier loupe sampler
  - `crates/pinex-capture/` -- ScreenCaptureKit (macOS) / WGC+GDI (Windows) capture, window/element snapping, deterministic mock backend, 4K memory-regression tests
  - `crates/pinex-native-ui/` -- Zero-WebView capture overlay, floating HUD toolbar, and pinned image window controllers + native macOS/Windows implementations
  - `crates/pinex-ocr/` -- Ephemeral stdio OCR and QR worker process (Apple Vision / WinRT OCR) with 15s idle TTL self-exit
  - `crates/pinex-scroll/` -- Downsampled luminance NCC scrolling screenshot stitcher with disk spillover
  - `crates/pinex-record/` -- Ephemeral bounded-ring screen recorder (hardware MP4 / permissive streaming GIF)
  - `src-tauri/` -- Tauri v2 tray-only host, worker short-circuit entrypoint (`--worker ocr|record|settings`), global shortcuts, and Settings JSON-RPC bridge
  - `src/` -- React + TypeScript Settings & Memory Diagnostics UI (`src/locales/{en,zh-CN}.json`, `src/components/BrandLogo.tsx`)
  - `scripts/generate-pinex-assets.mjs` -- Reproducible brand SVG/PNG/ICO/ICNS/Social Preview generator
  - `DESIGN.md` -- Canonical UI design system and Pinex brand specification (pinned to `02-fluent-win11` with macOS native chrome adaptation)
  - `.github/workflows/ci.yml` -- Cross-platform CI checks

## Verification Commands

```bash
# 1. Pure 7-bit ASCII source check & privacy/secret hygiene check
node -e 'const fs=require("node:fs"),p=require("node:path"),ex=new Set(["target","node_modules","dist","dist-release","release-artifacts","release-stage",".git"]),ok=/\.(rs|toml|ts|tsx|js|jsx|mjs|cjs|css|ps1|yml|yaml)$/i;(function w(d){for(const e of fs.readdirSync(d,{withFileTypes:true})){const f=p.join(d,e.name);if(e.isDirectory()){if(!ex.has(e.name))w(f)}else if(e.isFile()&&ok.test(e.name)&&fs.readFileSync(f).some(b=>b>127)){console.error("Non-ASCII:",f);process.exit(1)}}})(".");console.log("OK: pure 7-bit ASCII");'
node scripts/check-privacy.mjs

# 2. Frontend typecheck, tests, and build
pnpm typecheck
pnpm test
pnpm build

# 3. Rust lint and full workspace tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 4. Standalone Release build
pnpm tauri build
```

## Project-Specific Constraints

- **Pure 7-bit ASCII source files**: Keep all `*.rs`, `*.toml`, `*.ts`, `*.tsx`, `*.js`, `*.mjs`, `*.css`, `*.ps1`, and `*.yml` files 100% pure 7-bit ASCII English (zero non-ASCII bytes). Put Simplified Chinese UI copy exclusively in UTF-8 locale JSON files (e.g. `src/locales/zh-CN.json`).
- **Locked visual world (`DESIGN.md`)**: Follow `DESIGN.md` (`preset: "02-fluent-win11"`, `pinned: true`) for all Settings UI tokens, Mica/layer depth physics, `4px`/`8px` radii, bottom-stroked controls, dark-mode `#60cdff` on `#0a0a0a` contrast, and macOS native vibrancy/traffic-light chrome rules under `[data-platform="macos"]`. Never re-roll or drift from the pinned visual world.
- **Zero-WebView idle & strict memory budget**: Never create hidden WebViews at startup (`app.windows: []`), never use WebViews for capture overlays or pinned windows, and always destroy (`close()`, never `hide()`) the Settings WebView on close so idle RSS stays under 20 MB.
- **Ephemeral media workers & lazy font init**: OCR and screen recording MUST execute in short-lived child workers (`--worker ocr` / `--worker record`) that self-exit to return 100% of framework RAM to the OS. Keep `cosmic-text::FontSystem` lazily initialized behind `OnceLock` so idle startup allocates 0 MB for fonts.
- **Explicit RGBA buffer Drop accounting & Palex-safe clipboard**: Track live `RgbaBuffer` allocations via atomic byte counters and release capture buffers immediately on drop. Write standard OS clipboard image formats (`public.png` on macOS, `CF_DIBV5` / `PNG` on Windows) without concealed, transient, or monitor-exclusion markers so clipboard managers like Palex work seamlessly.
- **Permissive licenses only**: Dual-licensed `MIT OR Apache-2.0`; never add GPL/AGPL/LGPL dependencies.
- **Test isolation**: Never mutate user LaunchAgents, registry run keys, or real user config directories when `PINEX_DATA_DIR` is set.
